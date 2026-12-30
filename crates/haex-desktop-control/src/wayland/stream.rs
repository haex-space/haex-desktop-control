//! The shared screens as PipeWire streams: the last picture of each, and the pointer, which comes beside the pixels.

use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pipewire::buffer::Buffer;
use pipewire::spa::buffer::ChunkFlags;
use pipewire::spa::buffer::meta::{MetaBitmap, MetaCursor, MetaVideoTransform, Metadata};
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{ChoiceValue, Object, Pod, Property, Value, object, property};
use pipewire::spa::sys::{SPA_PARAM_META_size, SPA_PARAM_META_type};
use pipewire::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Id, SpaTypes};
use pipewire::stream::{Stream, StreamBox, StreamFlags, StreamListener, StreamState};
use tokio::sync::Notify;

use super::pointer::{LARGEST, Pointer, read_shape, scale};
use super::turned::Turned;
use super::watch::Watch;
use crate::error::Error;
use crate::picture::Frame;
use crate::types::{Position, ScreenId};

/// A stream, and the size of the screen for which its pointer is told, if not for its pixels.
type Node = (u32, Option<(u32, u32)>);

/// All shared screens. Dropping it ends the thread that reads them.
pub(super) struct Streams {
    feeds: Vec<Arc<Feed>>,
    end: pipewire::channel::Sender<()>,
}

impl Streams {
    pub(super) fn open(
        remote: OwnedFd,
        nodes: Vec<Node>,
        watch: Arc<Watch>,
    ) -> Result<Self, Error> {
        let feeds: Vec<Arc<Feed>> = nodes.iter().map(|_| Arc::default()).collect();
        let (end, ended) = pipewire::channel::channel();
        let screens: Vec<(Node, Arc<Feed>)> = nodes.into_iter().zip(feeds.clone()).collect();
        std::thread::Builder::new()
            .name("haex-desktop-screen".into())
            .spawn(move || {
                if let Err(error) = read(remote, &screens, &watch, ended) {
                    for (_, feed) in &screens {
                        feed.fail(&error);
                    }
                    watch.ends.sharing_ended();
                }
            })
            .map_err(Error::system)?;
        Ok(Self { feeds, end })
    }

    pub(super) fn feeds(&self) -> &[Arc<Feed>] {
        &self.feeds
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        let _ = self.end.send(());
    }
}

/// The last picture of one screen.
#[derive(Default)]
pub(super) struct Feed {
    state: Mutex<State>,
    changed: Notify,
}

#[derive(Default)]
struct State {
    pixels: Option<Pixels>,
    pointer: Pointer,
    failed: Option<Error>,
    /// The system sends nothing now. GNOME does so for good when the screen has changed.
    paused: bool,
}

/// As the system sent them, because most of them nobody asks for.
#[derive(Default)]
struct Pixels {
    width: u32,
    height: u32,
    blue_first: bool,
    turned: Turned,
    bytes: Vec<u8>,
}

impl Feed {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fail(&self, error: &Error) {
        self.state().failed = Some(error.clone());
        self.changed.notify_waiters();
    }

    pub(super) fn size_now(&self) -> Option<(u32, u32)> {
        let state = self.state();
        state
            .pixels
            .as_ref()
            .map(|pixels| pixels.turned.size((pixels.width, pixels.height)))
    }

    /// Waits for the first picture.
    pub(super) async fn size(&self, at_most: Duration) -> Result<(u32, u32), Error> {
        let size = async {
            loop {
                let mut changed = std::pin::pin!(self.changed.notified());
                changed.as_mut().enable();
                if let Some(error) = self.state().failed.clone() {
                    return Err(error);
                }
                if let Some(size) = self.size_now() {
                    return Ok(size);
                }
                changed.await;
            }
        };
        tokio::time::timeout(at_most, size)
            .await
            .unwrap_or_else(|_| Err(Error::system("the system sent no picture")))
    }

    pub(super) fn frame(&self) -> Result<Frame, Error> {
        let state = self.state();
        if let Some(error) = &state.failed {
            return Err(error.clone());
        }
        if state.paused {
            return Err(Error::system("the system stopped showing this screen"));
        }
        let pixels = state.pixels.as_ref();
        let pixels = pixels.ok_or_else(|| Error::system("the system sent no picture"))?;
        let mut rgba = pixels.bytes.clone();
        for pixel in rgba.as_chunks_mut::<4>().0 {
            if pixels.blue_first {
                pixel.swap(0, 2);
            }
            // Often not set at all.
            pixel[3] = 255;
        }
        let came = (pixels.width, pixels.height);
        let (width, height) = pixels.turned.size(came);
        let frame = Frame::new(width, height, pixels.turned.pixels(rgba, came))?;
        Ok(frame.with_pointer(state.pointer.pixels(Instant::now())))
    }

    /// Copies the pixels without the gaps the system leaves at the end of a row. An error means that the screen was turned.
    fn keep(&self, buffer: &mut Buffer<'_>, format: &VideoInfoRaw) -> Result<(), Error> {
        let (width, height) = (format.size().width, format.size().height);
        let turned = turned(buffer);
        let Some(data) = buffer.datas_mut().first_mut() else {
            return Ok(());
        };
        let chunk = data.chunk();
        let row = width as usize * 4;
        let start = chunk.offset() as usize;
        let stride = usize::try_from(chunk.stride()).unwrap_or(0).max(row);
        let Some(bytes) = data.data() else {
            return Ok(());
        };
        let end = start + stride * (height as usize).saturating_sub(1) + row;
        if row == 0 || height == 0 || end > bytes.len() {
            return Ok(());
        }
        let mut state = self.state();
        // Only a half turn is noticed here. With every other one the devices for input change too.
        if let Some(before) = &state.pixels
            && before.turned != turned
        {
            return Err(Error::system("a shared screen was turned"));
        }
        let pixels = state.pixels.get_or_insert_default();
        pixels.width = width;
        pixels.height = height;
        pixels.turned = turned;
        pixels.blue_first = matches!(format.format(), VideoFormat::BGRx | VideoFormat::BGRA);
        pixels.bytes.clear();
        for line in bytes[start..end].chunks(stride) {
            pixels.bytes.extend_from_slice(&line[..row]);
        }
        drop(state);
        self.changed.notify_waiters();
        Ok(())
    }
}

fn read(
    remote: OwnedFd,
    screens: &[(Node, Arc<Feed>)],
    watch: &Arc<Watch>,
    ended: pipewire::channel::Receiver<()>,
) -> Result<(), Error> {
    pipewire::init();
    let main_loop = pipewire::main_loop::MainLoopRc::new(None).map_err(Error::system)?;
    let context = pipewire::context::ContextRc::new(&main_loop, None).map_err(Error::system)?;
    let core = context.connect_fd_rc(remote, None).map_err(Error::system)?;
    let _ended = ended.attach(main_loop.loop_(), {
        let main_loop = main_loop.clone();
        move |()| main_loop.quit()
    });
    let mut streams = Vec::new();
    for (index, ((node, pointer_for), feed)) in screens.iter().enumerate() {
        let stream = StreamBox::new(
            &core,
            "haex-desktop-control",
            pipewire::properties::properties! {
                *pipewire::keys::MEDIA_TYPE => "Video",
                *pipewire::keys::MEDIA_CATEGORY => "Capture",
                *pipewire::keys::MEDIA_ROLE => "Screen",
            },
        )
        .map_err(Error::system)?;
        let reader = Reader {
            screen: ScreenId(index as u32),
            feed: feed.clone(),
            watch: watch.clone(),
            pointer_for: *pointer_for,
            only: screens.len() == 1,
            format: VideoInfoRaw::default(),
        };
        let listener = reader.listen(&stream)?;
        let format = bytes(offered_formats())?;
        let format = Pod::from_bytes(&format).ok_or_else(|| Error::system("no formats"))?;
        let flags = StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS;
        stream
            .connect(Direction::Input, Some(*node), flags, &mut [format])
            .map_err(Error::system)?;
        streams.push((listener, stream));
    }
    main_loop.run();
    // A listener goes before its stream.
    for (listener, stream) in streams {
        listener.unregister();
        drop(stream);
    }
    Ok(())
}

/// Reads one stream.
struct Reader {
    screen: ScreenId,
    feed: Arc<Feed>,
    watch: Arc<Watch>,
    pointer_for: Option<(u32, u32)>,
    /// No other screen is shared.
    only: bool,
    format: VideoInfoRaw,
}

impl Reader {
    fn listen(self, stream: &Stream) -> Result<StreamListener<Self>, Error> {
        stream
            .add_local_listener_with_user_data(self)
            .state_changed(|_, reader, old, new| match new {
                StreamState::Error(error) => reader.over(&error),
                StreamState::Unconnected if old != StreamState::Unconnected => {
                    reader.over("the stream was closed");
                }
                StreamState::Paused => reader.feed.state().paused = true,
                StreamState::Streaming => reader.feed.state().paused = false,
                _ => {}
            })
            .param_changed(|stream, reader, id, param| {
                let format = param.filter(|_| id == ParamType::Format.as_raw());
                if let Some(format) = format
                    && let Err(error) = reader.take_format(stream, format)
                {
                    reader.over(&error.to_string());
                }
            })
            .process(|stream, reader| {
                let mut newest = None;
                while let Some(mut buffer) = stream.dequeue_buffer() {
                    if reader.look_at(&mut buffer) {
                        newest = Some(buffer);
                    }
                }
                if let Some(buffer) = &mut newest
                    && let Err(error) = reader.feed.keep(buffer, &reader.format)
                {
                    reader.over(&error.to_string());
                }
            })
            .register()
            .map_err(Error::system)
    }

    fn over(&self, why: &str) {
        // After a half turn every picture says so again.
        if self.feed.state().failed.is_some() {
            return;
        }
        tracing::warn!(why, "a screen is no longer shared");
        self.feed.fail(&Error::system(why));
        self.watch.ends.sharing_ended();
    }

    fn take_format(&mut self, stream: &Stream, format: &Pod) -> Result<(), Error> {
        self.format
            .parse(format)
            .map_err(|error| Error::system(format!("unknown format: {error:?}")))?;
        let pointer = bytes(room_for_pointer())?;
        let pointer = Pod::from_bytes(&pointer).ok_or_else(|| Error::system("no pointer"))?;
        let turned = bytes(room_for_turned())?;
        let turned = Pod::from_bytes(&turned).ok_or_else(|| Error::system("no turn"))?;
        stream
            .update_params(&mut [pointer, turned])
            .map_err(Error::system)
    }

    /// Takes the pointer from a buffer. Whether it holds pixels too: some systems send the pointer alone.
    fn look_at(&self, buffer: &mut Buffer<'_>) -> bool {
        let turned = turned(buffer);
        let pointer = buffer.find_meta::<MetaCursor>();
        if let Some(pointer) = pointer.filter(|pointer| pointer.is_valid()) {
            let came = (self.format.size().width, self.format.size().height);
            let place = (pointer.position().x, pointer.position().y);
            let place = turned.back().place(place, came);
            let at = Position {
                screen: self.screen,
                x: f64::from(place.0),
                y: f64::from(place.1),
            };
            // A system may tell of a pointer that is on the next screen and only reaches into this one. That screen tells
            // of it too, if it is shared. With a single one, the user has taken the pointer away.
            let (width, height) = turned.size(came);
            let inside = |at: f64, size: u32| at >= 0.0 && at < f64::from(size);
            if self.only || inside(at.x, width) && inside(at.y, height) {
                self.watch.pointer_at(Instant::now(), at);
            }
            let mut state = self.feed.state();
            state.pointer.moved(Instant::now(), place);
            // It comes only when it has changed.
            if let Some(shape) = read_shape(pointer, scale((width, height), self.pointer_for)) {
                state.pointer.shape = shape;
            }
        }
        buffer.datas_mut().first().is_some_and(|data| {
            let chunk = data.chunk();
            chunk.size() > 0 && !chunk.flags().contains(ChunkFlags::CORRUPTED)
        })
    }
}

/// How the picture in a buffer is turned.
fn turned(buffer: &Buffer<'_>) -> Turned {
    let told = buffer.find_meta::<MetaVideoTransform>();
    let turned = told.and_then(|told| Turned::told(told.transform()));
    turned.unwrap_or_default()
}

fn bytes(object: Object) -> Result<Vec<u8>, Error> {
    let cursor = std::io::Cursor::new(Vec::new());
    let (written, _) = PodSerializer::serialize(cursor, &Value::Object(object))
        .map_err(|error| Error::system(format!("{error:?}")))?;
    Ok(written.into_inner())
}

fn offered_formats() -> Object {
    object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        property!(FormatProperties::MediaType, Id, MediaType::Video),
        property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        property!(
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
    )
}

/// Asks for the pointer beside the pixels. Systems send its picture with it and offer only sizes that hold one.
fn room_for_pointer() -> Object {
    let room =
        |side: usize| (size_of::<MetaCursor>() + size_of::<MetaBitmap>() + side * side * 4) as i32;
    let sizes = ChoiceEnum::Range {
        default: room(64),
        min: room(1),
        max: room(LARGEST as usize),
    };
    let sizes = Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), sizes)));
    room_for(MetaCursor::META_TYPE, sizes)
}

/// Asks how the picture is turned.
fn room_for_turned() -> Object {
    let size = Value::Int(size_of::<MetaVideoTransform>() as i32);
    room_for(MetaVideoTransform::META_TYPE, size)
}

fn room_for(what: u32, size: Value) -> Object {
    Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(SPA_PARAM_META_type, Value::Id(Id(what))),
            Property::new(SPA_PARAM_META_size, size),
        ],
    }
}
