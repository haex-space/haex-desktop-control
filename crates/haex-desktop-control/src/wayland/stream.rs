//! The shared screens as PipeWire streams: the last picture of each, and the pointer, which comes beside the pixels.

use std::collections::{HashSet, VecDeque};
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pipewire::buffer::Buffer;
use pipewire::spa::buffer::ChunkFlags;
use pipewire::spa::buffer::meta::{MetaBitmap, MetaCursor, Metadata};
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{ChoiceValue, Object, Pod, Property, Value, object, property};
use pipewire::spa::sys::{SPA_PARAM_META_size, SPA_PARAM_META_type};
use pipewire::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Id, SpaTypes};
use pipewire::stream::{Stream, StreamBox, StreamFlags, StreamListener, StreamState};
use tokio::sync::Notify;

use super::watch::Watch;
use crate::error::Error;
use crate::picture::Frame;
use crate::types::{Position, ScreenId};

/// How long the pixels may still show the pointer where it no longer is.
const LAG: Duration = Duration::from_millis(150);
/// Along one side, in pixels.
const LARGEST_POINTER: u32 = 1024;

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
}

/// Where the pointer is and was a moment ago, the newest last, and its shape as the pixels around that place.
#[derive(Default)]
struct Pointer {
    at: VecDeque<(Instant, (i32, i32))>,
    shape: Vec<(i32, i32)>,
}

impl Pointer {
    fn moved(&mut self, now: Instant, to: (i32, i32)) {
        if self.at.back().is_some_and(|(_, at)| *at == to) {
            return;
        }
        // Until this moment it was at the last place, so that one stays however old it is.
        while self
            .at
            .get(1)
            .is_some_and(|(since, _)| now.duration_since(*since) > LAG)
        {
            self.at.pop_front();
        }
        self.at.push_back((now, to));
    }

    fn pixels(&self, now: Instant) -> impl Iterator<Item = (u32, u32)> {
        let left = self.at.iter().skip(1).map(|(since, _)| Some(*since));
        // Each place with the time at which the pointer left it. It has not left the last one.
        let places = self.at.iter().zip(left.chain([None]));
        places
            .filter(move |(_, left)| left.is_none_or(|left| now.duration_since(left) <= LAG))
            .flat_map(|((_, at), _)| self.shape.iter().map(move |pixel| (at, pixel)))
            .filter_map(|(at, pixel)| {
                let x = at.0.checked_add(pixel.0)?;
                let y = at.1.checked_add(pixel.1)?;
                Some((x.try_into().ok()?, y.try_into().ok()?))
            })
    }
}

/// The pixels that are not transparent, and those beside them, around the point that clicks.
fn shape(
    alpha: impl Fn(i32, i32) -> u8,
    (width, height): (i32, i32),
    tip: (i32, i32),
) -> Vec<(i32, i32)> {
    let mut shape = Vec::new();
    for y in -1..=height {
        for x in -1..=width {
            let near = (y - 1..=y + 1).flat_map(|y| (x - 1..=x + 1).map(move |x| (x, y)));
            let inside = |(x, y): &(i32, i32)| (0..width).contains(x) && (0..height).contains(y);
            if near.filter(inside).any(|(x, y)| alpha(x, y) > 0) {
                shape.push((x - tip.0, y - tip.1));
            }
        }
    }
    shape
}

/// How many pixels stand for one of the desktop's. The longer sides are compared, because a screen may be turned.
fn scale(pixels: (u32, u32), size: Option<(u32, u32)>) -> f64 {
    let size = size.map_or(0, |size| size.0.max(size.1));
    if size == 0 {
        return 1.0;
    }
    let scale = f64::from(pixels.0.max(pixels.1)) / f64::from(size);
    scale.clamp(1.0, 8.0)
}

/// The shape with every pixel this many times as large.
fn enlarged(shape: &[(i32, i32)], scale: f64) -> Vec<(i32, i32)> {
    let along = |at: i32| {
        let start = (f64::from(at) * scale).floor() as i32;
        start..(f64::from(at + 1) * scale).ceil() as i32
    };
    let all: HashSet<_> = shape
        .iter()
        .flat_map(|(x, y)| along(*y).flat_map(|y| along(*x).map(move |x| (x, y))))
        .collect();
    all.into_iter().collect()
}

/// As the system sent them, because most of them nobody asks for.
#[derive(Default)]
struct Pixels {
    width: u32,
    height: u32,
    blue_first: bool,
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
            .map(|pixels| (pixels.width, pixels.height))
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
        let frame = Frame::new(pixels.width, pixels.height, rgba)?;
        Ok(frame.with_pointer(state.pointer.pixels(Instant::now())))
    }

    /// Copies the pixels without the gaps the system leaves at the end of a row.
    fn keep(&self, buffer: &mut Buffer<'_>, format: &VideoInfoRaw) {
        let (width, height) = (format.size().width, format.size().height);
        let Some(data) = buffer.datas_mut().first_mut() else {
            return;
        };
        let chunk = data.chunk();
        let row = width as usize * 4;
        let start = chunk.offset() as usize;
        let stride = usize::try_from(chunk.stride()).unwrap_or(0).max(row);
        let Some(bytes) = data.data() else {
            return;
        };
        let end = start + stride * (height as usize).saturating_sub(1) + row;
        if row == 0 || height == 0 || end > bytes.len() {
            return;
        }
        let mut state = self.state();
        let pixels = state.pixels.get_or_insert_default();
        pixels.width = width;
        pixels.height = height;
        pixels.blue_first = matches!(format.format(), VideoFormat::BGRx | VideoFormat::BGRA);
        pixels.bytes.clear();
        for line in bytes[start..end].chunks(stride) {
            pixels.bytes.extend_from_slice(&line[..row]);
        }
        drop(state);
        self.changed.notify_waiters();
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
                if let Some(buffer) = &mut newest {
                    reader.feed.keep(buffer, &reader.format);
                }
            })
            .register()
            .map_err(Error::system)
    }

    fn over(&self, why: &str) {
        self.feed.fail(&Error::system(why));
        self.watch.ends.sharing_ended();
    }

    fn take_format(&mut self, stream: &Stream, format: &Pod) -> Result<(), Error> {
        self.format
            .parse(format)
            .map_err(|error| Error::system(format!("unknown format: {error:?}")))?;
        let pointer = bytes(room_for_pointer())?;
        let pointer = Pod::from_bytes(&pointer).ok_or_else(|| Error::system("no pointer"))?;
        stream.update_params(&mut [pointer]).map_err(Error::system)
    }

    /// Takes the pointer from a buffer. Whether it holds pixels too: some systems send the pointer alone.
    fn look_at(&self, buffer: &mut Buffer<'_>) -> bool {
        let pointer = buffer.find_meta::<MetaCursor>();
        if let Some(pointer) = pointer.filter(|pointer| pointer.is_valid()) {
            let at = Position {
                screen: self.screen,
                x: f64::from(pointer.position().x),
                y: f64::from(pointer.position().y),
            };
            // A system may tell of a pointer that is on the next screen and only reaches into this one. That screen tells
            // of it too, if it is shared. With a single one, the user has taken the pointer away.
            let (width, height) = (self.format.size().width, self.format.size().height);
            let inside = |at: f64, size: u32| at >= 0.0 && at < f64::from(size);
            if self.only || inside(at.x, width) && inside(at.y, height) {
                self.watch.pointer_at(Instant::now(), at);
            }
            let mut state = self.feed.state();
            let place = (pointer.position().x, pointer.position().y);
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

/// The pointer's new shape. `None` when it says nothing about it, and no pixels when the pointer is invisible.
fn read_shape(pointer: &MetaCursor, scale: f64) -> Option<Vec<(i32, i32)>> {
    let bitmap = pointer.bitmap()?;
    if bitmap.offset() == 0 {
        return Some(Vec::new());
    }
    let alpha = match bitmap.format() {
        VideoFormat::BGRA | VideoFormat::RGBA => 3,
        VideoFormat::ARGB | VideoFormat::ABGR => 0,
        _ => return None,
    };
    let (width, height) = (bitmap.size().width, bitmap.size().height);
    let stride = usize::try_from(bitmap.stride()).ok()?;
    if width > LARGEST_POINTER || height > LARGEST_POINTER || stride < width as usize * 4 {
        return None;
    }
    let bytes = bitmap.bitmap_data()?;
    let alpha = |x: i32, y: i32| bytes[y as usize * stride + x as usize * 4 + alpha];
    let tip = (pointer.hotspot().x, pointer.hotspot().y);
    let shape = shape(alpha, (width as i32, height as i32), tip);
    Some(if scale > 1.0 {
        enlarged(&shape, scale)
    } else {
        shape
    })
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
        max: room(LARGEST_POINTER as usize),
    };
    let sizes = Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), sizes)));
    Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(SPA_PARAM_META_type, Value::Id(Id(MetaCursor::META_TYPE))),
            Property::new(SPA_PARAM_META_size, sizes),
        ],
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
