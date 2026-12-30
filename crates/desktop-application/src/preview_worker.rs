//! Short-lived PDF renderer. The budget applies to the decoder process
//! only, including data expanded from compressed streams before painting.
use anyhow::{Context, Result, ensure};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, vello_cpu::color::palette::css::WHITE,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    io::{Read, Write},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Duration,
};

const UNLIMITED: usize = usize::MAX;
const PAGE_BUDGET: usize = 256 * 1024 * 1024;
static REMAINING: AtomicUsize = AtomicUsize::new(UNLIMITED);

#[global_allocator]
static ALLOCATOR: PageAllocator = PageAllocator;

struct PageAllocator;

fn stop_worker() -> ! {
    // Do not allocate, unwind, flush a partial result or run application
    // cleanup inside the allocator. A short response is a failed preview.
    #[cfg(unix)]
    unsafe {
        unsafe extern "C" {
            fn _exit(status: i32) -> !;
        }
        _exit(2)
    }
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Threading::ExitProcess(2)
    }
}

fn charge(size: usize) {
    if REMAINING.load(Relaxed) != UNLIMITED
        && REMAINING
            .try_update(Relaxed, Relaxed, |n| n.checked_sub(size))
            .is_err()
    {
        stop_worker();
    }
}

// SAFETY: All memory and layout operations pass unchanged to System. The
// budget counts cumulative allocations, so releasing a buffer cannot allow
// a document to repeatedly inflate large streams. No allocator path allocates.
unsafe impl GlobalAlloc for PageAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        charge(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        charge(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        charge(size.saturating_sub(layout.size()));
        unsafe { System.realloc(ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

pub fn run() -> Result<()> {
    REMAINING.store(PAGE_BUDGET, Relaxed);
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(12));
        stop_worker();
    });
    let mut input = std::io::stdin().lock();
    let mut page = [0; 4];
    input.read_exact(&mut page)?;
    let mut source = Vec::new();
    const LIMIT: u64 = 12 * 1024 * 1024;
    input.take(LIMIT + 1).read_to_end(&mut source)?;
    ensure!(source.len() as u64 <= LIMIT, "PDF too large");
    write_page(
        source,
        u32::from_le_bytes(page) as usize,
        std::io::stdout().lock(),
    )
}

fn scale(width: f32, height: f32) -> Result<f32> {
    let factor = (2048.0 / width.max(height)).min(2.0);
    ensure!(
        [width, height]
            .iter()
            .all(|n| n.is_finite() && (1.0..=2049.0).contains(&(n * factor))),
        "Unsupported PDF page dimensions"
    );
    Ok(factor)
}

fn write_page(source: Vec<u8>, index: usize, mut out: impl Write) -> Result<()> {
    let pdf = Pdf::new(std::sync::Arc::new(source))
        .context("Cannot open this PDF. Check for password protection or damage.")?;
    let pages = pdf.pages();
    let count = pages.len();
    ensure!(index < count, "Page unavailable in this PDF");
    let page = &pages[index];
    let (w, h) = page.render_dimensions();
    let factor = scale(w, h)?;
    let bitmap = hayro::render(
        page,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: factor,
            y_scale: factor,
            bg_color: WHITE,
        },
    );
    let width = u32::from(bitmap.width());
    let height = u32::from(bitmap.height());

    for value in [width, height, u32::try_from(count)?] {
        out.write_all(&value.to_le_bytes())?;
    }
    out.write_all(bitmap.data_as_u8_slice())?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_and_extreme_page_dimensions() {
        for width in [0., -10., f32::NAN, f32::INFINITY, f32::MAX] {
            assert!(scale(width, 300.).is_err());
        }
        assert!(scale(10_000., 10_000.).unwrap() * 10_000. <= 2048.);
        assert!(write_page(b"invalid".to_vec(), 0, Vec::new()).is_err());
    }
}
