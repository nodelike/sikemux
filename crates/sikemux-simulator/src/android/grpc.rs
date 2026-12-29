//! The emulator's own gRPC service, which streams its screen to the desk without
//! costing the device anything, as Android Studio's Running Devices window reads it.
//! Only `streamScreenshot` is used, so its two messages are written out by hand.

use bytes::{Buf, BytesMut};
use http::Request;

const STREAM_SCREENSHOT: &str = "/android.emulation.control.EmulatorController/streamScreenshot";
const RGB888: u64 = 2;
/// One frame of a large phone screen fits several times over.
const WINDOW: u32 = 32 << 20;

/// One picture of the screen, upright as the device shows it now: three bytes a pixel.
pub(crate) struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: bytes::Bytes,
}

struct Crop {
    left: usize,
    top: usize,
    width: u32,
    height: u32,
    stride: usize,
}

impl Crop {
    fn copy_rows(&self, pixels: &[u8], out: &mut Vec<u8>) {
        let row = self.width as usize * 3;
        if row == self.stride {
            let start = self.top * self.stride;
            let end = start + self.height as usize * self.stride;
            if let Some(slice) = pixels.get(start..end) {
                out.extend_from_slice(slice);
            }
            return;
        }
        for line in pixels
            .chunks_exact(self.stride)
            .skip(self.top)
            .take(self.height as usize)
        {
            if let Some(slice) = line.get(self.left..self.left + row) {
                out.extend_from_slice(slice);
            }
        }
    }
}

impl Image {
    fn crop(&self, panel: (f64, f64), size: (f64, f64)) -> Option<Crop> {
        if self.width == 0
            || self.height == 0
            || panel.0 <= 0.
            || panel.1 <= 0.
            || !panel.0.is_finite()
            || !panel.1.is_finite()
            || size.0 <= 0.
            || size.1 <= 0.
            || !size.0.is_finite()
            || !size.1.is_finite()
        {
            return None;
        }
        let stride = (self.width as usize).checked_mul(3)?;
        let expected = stride.checked_mul(self.height as usize)?;
        if self.pixels.len() < expected {
            return None;
        }
        let (width, height) = (f64::from(self.width), f64::from(self.height));
        let turned = (width > height) != (panel.0 > panel.1);
        let as_shown = |(w, h): (f64, f64)| if turned { (h, w) } else { (w, h) };
        let (panel, size) = (as_shown(panel), as_shown(size));
        // A foldable's panel changes as it opens: bars measured for another panel cut nothing.
        if (width * panel.1 - height * panel.0).abs() > panel.0.max(panel.1) * 2. {
            return None;
        }
        let fit = (width / size.0).min(height / size.1);
        if !fit.is_finite() || fit <= 0. {
            return None;
        }
        let shown = |side: f64, whole: u32| ((side * fit).round() as u32).clamp(1, whole);
        let (shown_width, shown_height) = (shown(size.0, self.width), shown(size.1, self.height));
        if self.width.saturating_sub(shown_width) < 2
            && self.height.saturating_sub(shown_height) < 2
        {
            return None;
        }
        let left = (self.width - shown_width) as usize / 2 * 3;
        let top = (self.height - shown_height) as usize / 2;
        Some(Crop {
            left,
            top,
            width: shown_width,
            height: shown_height,
            stride,
        })
    }

    /// Encodes the image as `[width LE][height LE][RGB888 pixels]`, cropping out black bars in one
    /// pass when `bars` is present so the 60 fps stream avoids an intermediate pixel allocation.
    pub(crate) fn to_frame(&self, bars: Option<((f64, f64), (f64, f64))>) -> Vec<u8> {
        if let Some((panel, size)) = bars {
            if let Some(crop) = self.crop(panel, size) {
                let row = crop.width as usize * 3;
                let mut frame = Vec::with_capacity(8 + row * crop.height as usize);
                frame.extend_from_slice(&crop.width.to_le_bytes());
                frame.extend_from_slice(&crop.height.to_le_bytes());
                crop.copy_rows(&self.pixels, &mut frame);
                return frame;
            }
        }
        let mut frame = Vec::with_capacity(8 + self.pixels.len());
        frame.extend_from_slice(&self.width.to_le_bytes());
        frame.extend_from_slice(&self.height.to_le_bytes());
        frame.extend_from_slice(&self.pixels);
        frame
    }

    /// The picture without its black bars. A panel given another shape with `wm size` draws a
    /// display of `size` as large as it fits, in its middle, and the emulator streams the panel.
    #[cfg(all(test, unix))]
    pub(crate) fn without_bars(self, panel: (f64, f64), size: (f64, f64)) -> Self {
        let Some(crop) = self.crop(panel, size) else {
            return self;
        };
        let row = crop.width as usize * 3;
        let pixels = if row == crop.stride {
            let start = crop.top * crop.stride;
            let end = start + crop.height as usize * crop.stride;
            self.pixels.slice(start..end)
        } else {
            let mut out = Vec::with_capacity(row * crop.height as usize);
            crop.copy_rows(&self.pixels, &mut out);
            out.into()
        };
        Self {
            width: crop.width,
            height: crop.height,
            pixels,
        }
    }
}

/// Streams the screen, scaled to fit `width` by `height` pixels, to `on_image`
/// until it answers false or the emulator stops.
pub(crate) async fn stream_screenshot(
    port: u16,
    token: &str,
    width: u32,
    height: u32,
    mut on_image: impl FnMut(Image) -> bool,
) -> Result<(), String> {
    let socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|error| format!("could not reach the emulator: {error}"))?;
    socket
        .set_nodelay(true)
        .map_err(|error| error.to_string())?;
    let (client, connection) = h2::client::Builder::new()
        .initial_window_size(WINDOW)
        .initial_connection_window_size(WINDOW)
        .max_frame_size(1 << 20)
        .handshake::<_, bytes::Bytes>(socket)
        .await
        .map_err(|error| format!("the emulator's stream did not open: {error}"))?;
    let connection = sikemux_base::runtime::spawn_task(async move {
        let _ = connection.await;
    });
    let result = read(client, port, token, width, height, &mut on_image).await;
    connection.abort();
    result
}

async fn read(
    client: h2::client::SendRequest<bytes::Bytes>,
    port: u16,
    token: &str,
    width: u32,
    height: u32,
    on_image: &mut impl FnMut(Image) -> bool,
) -> Result<(), String> {
    let mut client = client.ready().await.map_err(|error| error.to_string())?;
    let request = Request::post(format!("http://127.0.0.1:{port}{STREAM_SCREENSHOT}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .header("authorization", format!("Bearer {token}"))
        .body(())
        .map_err(|error| error.to_string())?;
    let (response, mut send) = client
        .send_request(request, false)
        .map_err(|error| error.to_string())?;
    let mut format = Vec::new();
    field_varint(&mut format, 1, RGB888);
    field_varint(&mut format, 3, u64::from(width));
    field_varint(&mut format, 4, u64::from(height));
    send.send_data(framed(&format), true)
        .map_err(|error| error.to_string())?;
    let response = response.await.map_err(|error| error.to_string())?;
    refused(response.headers())?;
    let mut body = response.into_body();
    let mut buffer = BytesMut::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.map_err(|error| error.to_string())?;
        let _ = body.flow_control().release_capacity(chunk.len());
        buffer.extend_from_slice(&chunk);
        while let Some(message) = message(&mut buffer) {
            if let Some(image) = image(message) {
                if image.width > 0 && image.height > 0 && !on_image(image) {
                    return Ok(());
                }
            }
        }
    }
    if let Ok(Some(trailers)) = body.trailers().await {
        refused(&trailers)?;
    }
    Err("the emulator stopped streaming its screen".into())
}

fn refused(headers: &http::HeaderMap) -> Result<(), String> {
    let status = headers
        .get("grpc-status")
        .and_then(|status| status.to_str().ok());
    match status {
        None | Some("0") => Ok(()),
        Some(code) => Err(format!(
            "the emulator refused its screen ({code}): {}",
            headers
                .get("grpc-message")
                .and_then(|message| message.to_str().ok())
                .unwrap_or_default()
        )),
    }
}

fn framed(message: &[u8]) -> bytes::Bytes {
    let mut out = Vec::with_capacity(message.len() + 5);
    out.push(0);
    out.extend_from_slice(&(message.len() as u32).to_be_bytes());
    out.extend_from_slice(message);
    out.into()
}

/// The next whole message in `buffer`, once it has all arrived.
fn message(buffer: &mut BytesMut) -> Option<bytes::Bytes> {
    let header: [u8; 4] = buffer.get(1..5)?.try_into().ok()?;
    let length = u32::from_be_bytes(header) as usize;
    if buffer.len().saturating_sub(5) < length {
        return None;
    }
    buffer.advance(5);
    Some(buffer.split_to(length).freeze())
}

fn field_varint(out: &mut Vec<u8>, field: u64, value: u64) {
    varint(out, field << 3);
    varint(out, value);
}

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn read_varint(data: &mut bytes::Bytes) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        if !data.has_remaining() {
            return None;
        }
        let byte = data.get_u8();
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

/// Each field of a message: its number, and its value as a number or as bytes.
fn fields(mut data: bytes::Bytes) -> Vec<(u64, Result<u64, bytes::Bytes>)> {
    let mut found = Vec::new();
    while data.has_remaining() {
        let Some(key) = read_varint(&mut data) else {
            break;
        };
        let value = match key & 7 {
            0 => read_varint(&mut data).map(Ok),
            1 if data.remaining() >= 8 => Some(Ok(data.get_u64_le())),
            2 => read_varint(&mut data)
                .and_then(|length| usize::try_from(length).ok())
                .filter(|length| *length <= data.remaining())
                .map(|length| Err(data.split_to(length))),
            5 if data.remaining() >= 4 => Some(Ok(u64::from(data.get_u32_le()))),
            _ => None,
        };
        let Some(value) = value else {
            break;
        };
        found.push((key >> 3, value));
    }
    found
}

pub(super) fn image(message: bytes::Bytes) -> Option<Image> {
    let (mut width, mut height, mut pixels) = (0u32, 0u32, None);
    for (field, value) in fields(message) {
        match (field, value) {
            (1, Err(format)) => {
                for (field, value) in fields(format) {
                    match (field, value) {
                        (3, Ok(value)) => width = u32::try_from(value).ok()?,
                        (4, Ok(value)) => height = u32::try_from(value).ok()?,
                        _ => {}
                    }
                }
            }
            (4, Err(bytes)) => pixels = Some(bytes),
            _ => {}
        }
    }
    if width == 0 || height == 0 {
        return None;
    }
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(3)?;
    let pixels = pixels.unwrap_or_default();
    (pixels.len() >= expected).then_some(Image {
        width,
        height,
        pixels,
    })
}
