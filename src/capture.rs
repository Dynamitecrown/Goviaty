//! Reads the colours around the edge of the screen through DXGI Desktop Duplication.
//!
//! Windows keeps the picture on the graphics card. "Gpu" lets the card shrink it
//! and fetches only a thumbnail; "Cpu" fetches the whole picture and samples it.
use crate::config::{Processing, Zone};
use crate::lights::Rgb;
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::{DISPLAY_DEVICEW, EnumDisplayDevicesW},
        },
    },
    core::{Interface, PCWSTR, Result},
};

const THUMBNAIL_WIDTH: u32 = 100;
const CPU_STEP: usize = 8;
/// 0-255, anything darker counts as black.
const BLACK: u8 = 16;

pub struct Monitor {
    /// Stays the same when other monitors come and go, unlike the monitor's number.
    pub id: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

pub struct Picture {
    pub colors: Vec<Rgb>,
    /// Nothing but black on the whole screen.
    pub blank: bool,
}

fn outputs() -> Result<Vec<(IDXGIAdapter1, IDXGIOutput, DXGI_OUTPUT_DESC)>> {
    let mut all = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for adapter in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
            for output in (0..).map_while(|i| adapter.EnumOutputs(i).ok()) {
                let description = output.GetDesc()?;
                if description.AttachedToDesktop.as_bool() {
                    all.push((adapter.clone(), output, description));
                }
            }
        }
    }
    Ok(all)
}

fn describe(description: &DXGI_OUTPUT_DESC) -> Monitor {
    let mut device = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
    // 1 = EDD_GET_DEVICE_INTERFACE_NAME: an id that belongs to the physical monitor.
    let _ = unsafe { EnumDisplayDevicesW(PCWSTR(description.DeviceName.as_ptr()), 0, &mut device, 1) };
    let id: Vec<u16> = device.DeviceID.iter().copied().take_while(|&c| c != 0).collect();
    let area = description.DesktopCoordinates;
    Monitor {
        id: String::from_utf16_lossy(&id),
        width: (area.right - area.left) as u32,
        height: (area.bottom - area.top) as u32,
        primary: area.left == 0 && area.top == 0,
    }
}

pub fn monitors() -> Vec<Monitor> {
    outputs().unwrap_or_default().iter().map(|(_, _, description)| describe(description)).collect()
}

pub struct Capture {
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    processing: Processing,
    /// Made for the first picture.
    copy: Option<Copy>,
    zones: Vec<Zone>,
}

struct Copy {
    /// Texture with ever smaller copies, only for Processing::Gpu.
    shrink: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, u32)>,
    readable: ID3D11Texture2D,
    width: usize,
    height: usize,
}

impl Copy {
    /// Takes the size from the picture: the one Windows reports for a turned
    /// monitor is turned, but its picture is not.
    unsafe fn new(screen: &ID3D11Texture2D, processing: Processing) -> Result<Self> {
        unsafe {
            let device = screen.GetDevice()?;
            let mut size = D3D11_TEXTURE2D_DESC::default();
            screen.GetDesc(&mut size);
            let (mut width, mut height) = (size.Width, size.Height);
            let mut shrink = None;
            if processing == Processing::Gpu {
                let level = (0..).take_while(|l| width >> (l + 1) >= THUMBNAIL_WIDTH && height >> (l + 1) > 0).count() as u32;
                let bind = D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0;
                let texture = make_texture(&device, width, height, level + 1, D3D11_USAGE_DEFAULT, bind, 0, D3D11_RESOURCE_MISC_GENERATE_MIPS.0)?;
                let mut view = None;
                device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
                shrink = Some((texture, view.unwrap(), level));
                (width, height) = (width >> level, height >> level);
            }
            let readable = make_texture(&device, width, height, 1, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0, 0)?;
            Ok(Self { shrink, readable, width: width as usize, height: height as usize })
        }
    }
}

impl Capture {
    /// Ok(None) if that monitor is not connected.
    pub fn new(monitor: Option<&str>, processing: Processing, zones: &[Zone]) -> Result<Option<Self>> {
        let chosen = outputs()?.into_iter().find(|(_, _, description)| {
            let candidate = describe(description);
            monitor.map_or(candidate.primary, |id| candidate.id == id)
        });
        let Some((adapter, output, description)) = chosen else { return Ok(None) };
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                // One thread does all the work; helper threads of the driver only add to it.
                D3D11_CREATE_DEVICE_SINGLETHREADED | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let (device, context) = (device.unwrap(), context.unwrap());
            let duplication = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
            Ok(Some(Self {
                context,
                duplication,
                processing,
                copy: None,
                zones: zones.iter().map(|&zone| unrotate(zone, description.Rotation)).collect(),
            }))
        }
    }

    /// Wait up to `wait_ms` for the picture to change. Waiting costs nothing.
    /// Ok(None) means no change; an error means the screen is locked or was reconfigured.
    pub fn next(&mut self, wait_ms: u32, boost: f32) -> Result<Option<Picture>> {
        unsafe {
            let (mut info, mut resource) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
            match self.duplication.AcquireNextFrame(wait_ms, &mut info, &mut resource) {
                Err(error) if error.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                other => other?,
            }
            // LastPresentTime is 0 if only the mouse moved.
            let picture = match resource {
                Some(resource) if info.LastPresentTime != 0 => self.read(&resource.cast()?, boost).map(Some),
                _ => Ok(None),
            };
            self.duplication.ReleaseFrame()?;
            picture
        }
    }

    unsafe fn read(&mut self, screen: &ID3D11Texture2D, boost: f32) -> Result<Picture> {
        unsafe {
            if self.copy.is_none() {
                self.copy = Some(Copy::new(screen, self.processing)?);
            }
            let copy = self.copy.as_ref().unwrap();
            if let Some((texture, view, level)) = &copy.shrink {
                self.context.CopySubresourceRegion(texture, 0, 0, 0, 0, screen, 0, None);
                self.context.GenerateMips(view);
                self.context.CopySubresourceRegion(&copy.readable, 0, 0, 0, 0, texture, *level, None);
            } else {
                self.context.CopyResource(&copy.readable, screen);
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&copy.readable, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let stride = mapped.RowPitch as usize;
            // The last row may end before a full stride.
            let bytes = std::slice::from_raw_parts(mapped.pData as *const u8, stride * (copy.height - 1) + copy.width * 4);
            let image = Image { bytes, stride, width: copy.width, height: copy.height, step: if copy.shrink.is_some() { 1 } else { CPU_STEP } };
            let colors = self.zones.iter().map(|&zone| boosted(image.average(zone), boost)).collect();
            let blank = image.is_blank();
            self.context.Unmap(&copy.readable, 0);
            Ok(Picture { colors, blank })
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn make_texture(device: &ID3D11Device, width: u32, height: u32, levels: u32, usage: D3D11_USAGE, bind: i32, cpu: i32, misc: i32) -> Result<ID3D11Texture2D> {
    let description = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: levels,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: usage,
        BindFlags: bind as u32,
        CPUAccessFlags: cpu as u32,
        MiscFlags: misc as u32,
    };
    let mut texture = None;
    unsafe { device.CreateTexture2D(&description, None, Some(&mut texture))? };
    Ok(texture.unwrap())
}

/// The captured picture of a turned monitor comes in unturned, so turn the zone instead.
fn unrotate(z: Zone, rotation: DXGI_MODE_ROTATION) -> Zone {
    match rotation {
        DXGI_MODE_ROTATION_ROTATE90 => Zone { x: z.y, y: 1.0 - z.x - z.w, w: z.h, h: z.w },
        DXGI_MODE_ROTATION_ROTATE180 => Zone { x: 1.0 - z.x - z.w, y: 1.0 - z.y - z.h, ..z },
        DXGI_MODE_ROTATION_ROTATE270 => Zone { x: 1.0 - z.y - z.h, y: z.x, w: z.h, h: z.w },
        _ => z,
    }
}

/// BGRA pixels, of which every `step`th is looked at.
struct Image<'a> {
    bytes: &'a [u8],
    stride: usize,
    width: usize,
    height: usize,
    step: usize,
}

impl Image<'_> {
    fn pixels(&self, x: std::ops::Range<usize>, y: std::ops::Range<usize>) -> impl Iterator<Item = &[u8; 4]> {
        y.step_by(self.step).flat_map(move |row| {
            let start = row * self.stride;
            self.bytes[start + x.start * 4..start + x.end * 4].as_chunks::<4>().0.iter().step_by(self.step)
        })
    }

    fn average(&self, zone: Zone) -> Rgb {
        let range = |from: f32, size: f32, length: usize| {
            let start = ((from * length as f32).round() as usize).min(length - 1);
            start..(((from + size) * length as f32).round() as usize).clamp(start + 1, length)
        };
        let (mut sum, mut count) = ([0u64; 3], 0u64);
        for pixel in self.pixels(range(zone.x, zone.w, self.width), range(zone.y, zone.h, self.height)) {
            for channel in 0..3 {
                sum[channel] += pixel[2 - channel] as u64;
            }
            count += 1;
        }
        sum.map(|total| total as f32 / count as f32)
    }

    /// A few lit pixels do not count: less than 1 in 500.
    fn is_blank(&self) -> bool {
        let (mut lit, mut count) = (0, 0);
        for pixel in self.pixels(0..self.width, 0..self.height) {
            lit += (pixel[0].max(pixel[1]).max(pixel[2]) > BLACK) as usize;
            count += 1;
        }
        lit * 500 < count
    }
}

/// Raise the saturation, keeping hue and brightness.
fn boosted(color: Rgb, boost: f32) -> Rgb {
    let max = color.into_iter().fold(0.0, f32::max);
    let min = color.into_iter().fold(255.0, f32::min);
    if max <= min {
        return color;
    }
    let saturation = (max - min) / max;
    let factor = (saturation * boost).min(1.0) / saturation;
    color.map(|channel| max - (max - channel) * factor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Placement, zone};

    fn image(bytes: &[u8]) -> Image<'_> {
        Image { bytes, stride: 416, width: 100, height: 60, step: 1 }
    }

    fn paint(bytes: &mut [u8], x: std::ops::Range<usize>, y: std::ops::Range<usize>, bgr: [u8; 3]) {
        for row in y {
            for column in x.clone() {
                bytes[row * 416 + column * 4..][..3].copy_from_slice(&bgr);
            }
        }
    }

    #[test]
    fn each_section_follows_its_own_corner() {
        let mut bytes = vec![0; 416 * 60];
        paint(&mut bytes, 0..25, 40..60, [0, 0, 200]);
        paint(&mut bytes, 75..100, 0..20, [200, 0, 0]);
        let colors: Vec<Rgb> = (0..6).map(|spot| image(&bytes).average(zone(Placement::Beside, spot, 6))).collect();
        assert_eq!(colors[0], [200.0, 0.0, 0.0], "bottom left is red");
        assert_eq!(colors[5], [0.0, 0.0, 200.0], "top right is blue");
        assert!(colors[1..5].iter().flatten().all(|&channel| channel == 0.0));
    }

    #[test]
    fn a_few_lit_pixels_are_still_blank_but_a_clock_is_not() {
        let mut bytes = vec![0; 416 * 60];
        assert!(image(&bytes).is_blank());
        paint(&mut bytes, 0..5, 0..1, [255; 3]);
        assert!(image(&bytes).is_blank());
        paint(&mut bytes, 0..20, 0..5, [255; 3]);
        assert!(!image(&bytes).is_blank());
    }

    #[test]
    fn boost_keeps_grey_and_brightness() {
        assert_eq!(boosted([80.0; 3], 2.0), [80.0; 3]);
        assert_eq!(boosted([200.0, 100.0, 100.0], 1.5), [200.0, 50.0, 50.0]);
    }
}
