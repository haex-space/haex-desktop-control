//! Task T008: does the `pipewire` crate report the pointer of a portal session? Only moves the pointer. Clicks and types
//! nothing, stores no picture.

use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use pipewire::spa::buffer::meta::{MetaBitmap, MetaCursor, Metadata};
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{ChoiceValue, Object, Pod, Property, Value};
use pipewire::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, SpaTypes};
use pipewire::stream::StreamFlags;

type Failure = Box<dyn std::error::Error + Send + Sync>;

#[derive(Default)]
struct Seen {
    frames: usize,
    with_pixels: usize,
    format: Option<(VideoFormat, u32, u32)>,
    pointer: Vec<(Instant, i32, i32)>,
    trouble: Vec<String>,
}

fn bytes(object: Object) -> Result<Vec<u8>, Failure> {
    let cursor = std::io::Cursor::new(Vec::new());
    let (written, _) = PodSerializer::serialize(cursor, &Value::Object(object))
        .map_err(|error| format!("{error:?}"))?;
    Ok(written.into_inner())
}

/// Asks for room for the pointer. Systems send its picture with it and offer only sizes that hold one.
fn pointer_param() -> Object {
    let room =
        |side: usize| (size_of::<MetaCursor>() + size_of::<MetaBitmap>() + side * side * 4) as i32;
    Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            // SPA_PARAM_META_type and SPA_PARAM_META_size
            Property::new(
                1,
                Value::Id(pipewire::spa::utils::Id(MetaCursor::META_TYPE)),
            ),
            Property::new(
                2,
                Value::Choice(ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: room(64),
                        min: room(1),
                        max: room(1024),
                    },
                ))),
            ),
        ],
    }
}

fn read(fd: OwnedFd, node: u32, seen: Arc<Mutex<Seen>>) -> Result<(), Failure> {
    pipewire::init();
    let main_loop = pipewire::main_loop::MainLoopRc::new(None)?;
    let context = pipewire::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_fd_rc(fd, None)?;
    let stream = pipewire::stream::StreamBox::new(
        &core,
        "haex-desktop-control",
        pipewire::properties::properties! {
            *pipewire::keys::MEDIA_TYPE => "Video",
            *pipewire::keys::MEDIA_CATEGORY => "Capture",
            *pipewire::keys::MEDIA_ROLE => "Screen",
        },
    )?;
    let (changed, params, process) = (seen.clone(), seen.clone(), seen);
    let _listener = stream
        .add_local_listener::<()>()
        .state_changed(move |_, (), old, new| {
            let mut seen = changed.lock().expect("no panic");
            seen.trouble.push(format!("{old:?} -> {new:?}"));
        })
        .param_changed(move |stream, (), id, param| {
            let Some(param) = param.filter(|_| id == ParamType::Format.as_raw()) else {
                return;
            };
            let mut seen = params.lock().expect("no panic");
            let mut info = VideoInfoRaw::default();
            if let Err(error) = info.parse(param) {
                seen.trouble.push(format!("format: {error:?}"));
                return;
            }
            seen.format = Some((info.format(), info.size().width, info.size().height));
            let asked = bytes(pointer_param()).and_then(|pointer| {
                let pod = Pod::from_bytes(&pointer).ok_or("no pod")?;
                Ok(stream.update_params(&mut [pod])?)
            });
            if let Err(error) = asked {
                seen.trouble.push(format!("pointer param: {error}"));
            }
        })
        .process(move |stream, ()| {
            while let Some(mut buffer) = stream.dequeue_buffer() {
                let now = Instant::now();
                let pointer = buffer.find_meta::<MetaCursor>();
                let at = pointer
                    .filter(|pointer| pointer.is_valid())
                    .map(|pointer| (now, pointer.position().x, pointer.position().y));
                let data = buffer.datas_mut().first_mut();
                let pixels =
                    data.is_some_and(|data| data.chunk().size() > 0 && data.data().is_some());
                let mut seen = process.lock().expect("no panic");
                seen.frames += 1;
                seen.with_pixels += usize::from(pixels);
                seen.pointer.extend(at);
            }
        })
        .register()?;
    let format = bytes(pipewire::spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pipewire::spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        pipewire::spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        pipewire::spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA
        ),
    ))?;
    let format = Pod::from_bytes(&format).ok_or("no pod")?;
    stream.connect(
        Direction::Input,
        Some(node),
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut [format],
    )?;
    main_loop.run();
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let desktop = RemoteDesktop::new().await?;
    let cast = Screencast::new().await?;
    let session = desktop.create_session(Default::default()).await?;
    let devices = SelectDevicesOptions::default().set_devices(DeviceType::POINTER);
    desktop.select_devices(&session, devices).await?;
    let sources = SelectSourcesOptions::default()
        .set_cursor_mode(CursorMode::METADATA)
        .set_sources(SourceType::MONITOR)
        .set_multiple(false);
    cast.select_sources(&session, sources).await?;
    let answer = desktop.start(&session, None, Default::default());
    let answer = answer.await?.response()?;
    let screen = answer.streams().first().ok_or("no screen was shared")?;
    let node = screen.pipe_wire_node_id();
    println!("shared: {:?}", screen.size());
    let fd = cast
        .open_pipe_wire_remote(&session, Default::default())
        .await?;
    let seen = Arc::new(Mutex::new(Seen::default()));
    let reader = seen.clone();
    std::thread::spawn(move || {
        if let Err(error) = read(fd, node, reader.clone()) {
            reader
                .lock()
                .expect("no panic")
                .trouble
                .push(error.to_string());
        }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;

    let move_to = |x: f64, y: f64| {
        desktop.notify_pointer_motion_absolute(&session, node, x, y, Default::default())
    };
    let near = |at: &(Instant, i32, i32), to: (f64, f64)| {
        (f64::from(at.1) - to.0).abs() <= 3.0 && (f64::from(at.2) - to.1).abs() <= 3.0
    };

    let (mut delays, mut lost) = (Vec::new(), Vec::new());
    for index in 0..60 {
        let to = (
            300.0 + f64::from(index) * 13.0,
            300.0 + f64::from(index * 37 % 400),
        );
        let first = seen.lock().expect("no panic").pointer.len();
        let sent = Instant::now();
        move_to(to.0, to.1).await?;
        let arrived = loop {
            let found = seen.lock().expect("no panic").pointer[first..]
                .iter()
                .find(|at| near(at, to))
                .map(|at| at.0);
            if found.is_some() || sent.elapsed() > Duration::from_millis(500) {
                break found;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        };
        match arrived {
            Some(at) => delays.push(at - sent),
            None => lost.push(index),
        }
    }
    delays.sort();
    let middle = delays.get(delays.len() / 2);
    println!(
        "60 moves: median {middle:?}, slowest {:?}, lost {lost:?}",
        delays.last()
    );

    let first = seen.lock().expect("no panic").pointer.len();
    let mut path = Vec::new();
    for index in 0..250 {
        let (sin, cos) = (f64::from(index) / 12.0).sin_cos();
        path.push((900.0 + 400.0 * cos, 600.0 + 300.0 * sin));
        move_to(path[index as usize].0, path[index as usize].1).await?;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    {
        let seen = seen.lock().expect("no panic");
        let reports = &seen.pointer[first..];
        let foreign = reports
            .iter()
            .filter(|at| !path.iter().any(|to| near(at, *to)));
        println!(
            "250 quick moves: {} reports, {} of them foreign",
            reports.len(),
            foreign.count()
        );
        println!(
            "{} frames, {} with pixels, format {:?}, last pointer {:?}, {:?}",
            seen.frames,
            seen.with_pixels,
            seen.format,
            seen.pointer.last().map(|at| (at.1, at.2)),
            seen.trouble
        );
    }
    session.close().await?;
    Ok(())
}
