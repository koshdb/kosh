//! One bounded raster at a time. The original bytes stay in the desktop
//! for page turns, and only the short-lived worker parses the PDF.
use super::*;
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
};

pub(super) struct Document {
    pub source: Arc<Vec<u8>>,
    pub index: usize,
    pub count: usize,
}

const MAX_SIDE: u32 = 2049;

fn read_page(mut input: impl Read, index: usize) -> Result<(image::RgbaImage, usize)> {
    let mut number = || -> Result<u32> {
        let mut bytes = [0; 4];
        input.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    };
    let (width, height, count) = (number()?, number()?, number()? as usize);
    ensure!(
        index < count && (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height),
        "Invalid page or dimensions"
    );
    let mut pixels = image::RgbaImage::new(width, height);
    input.read_exact(&mut pixels)?;
    Ok((pixels, count))
}

pub(super) fn render(source: Arc<Vec<u8>>, index: usize) -> Result<Raster> {
    ensure!(
        source.len() as u64 <= MAX_PREVIEW,
        "PDF exceeds the 12 MiB preview limit"
    );
    let page = u32::try_from(index)?;
    let mut cmd = Command::new(std::env::current_exe()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut worker = cmd
        .arg("--pdf-preview")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Could not start the PDF preview process")?;
    let result = (|| {
        let mut stdin = worker.stdin.take().context("Missing input pipe")?;
        stdin.write_all(&page.to_le_bytes())?;
        stdin.write_all(&source)?;
        drop(stdin);
        read_page(worker.stdout.take().context("Missing output pipe")?, index)
    })();
    if result.is_err() {
        let _ = worker.kill();
    }
    ensure!(
        worker.wait()?.success(),
        "Cannot preview this page. It may be damaged, password protected or too complex."
    );
    let (pixels, count) = result?;
    let (width, height) = pixels.dimensions();
    Ok(Raster {
        image: render_image(pixels),
        width,
        height,
        document: Some(Document {
            source,
            index,
            count,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_out_of_bounds_and_partial_worker_output() {
        for header in [[0, 1, 1], [MAX_SIDE + 1, 1, 1], [1, 1, 0], [2, 2, 1]] {
            let bytes: Vec<_> = header.into_iter().flat_map(u32::to_le_bytes).collect();
            assert!(read_page(bytes.as_slice(), 0).is_err());
        }
    }
}
