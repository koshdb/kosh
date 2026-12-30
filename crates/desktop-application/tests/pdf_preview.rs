use std::{
    io::Write,
    process::{Command, Stdio},
};

fn page(pdf: &[u8], index: u32) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kosh"))
        .arg("--pdf-preview")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&index.to_le_bytes()).unwrap();
    stdin.write_all(pdf).unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

#[test]
fn preview_process_emits_one_selected_page_or_nothing() {
    let source = b"%PDF-1.4\n\
            1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
            2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
            3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 30 20] >> endobj\n\
            4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 20 30] >> endobj\n\
            trailer << /Size 5 /Root 1 0 R >>\n%%EOF";
    for (index, width, height) in [(0, 60u32, 40u32), (1, 40, 60)] {
        let result = page(source, index);
        assert!(result.status.success());
        let header: Vec<_> = [width, height, 2]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert_eq!(&result.stdout[..12], &header);
        assert_eq!(result.stdout.len(), 12 + (width * height * 4) as usize);
    }
    for invalid in [page(source, 2), page(b"invalid", 0)] {
        assert!(!invalid.status.success());
        assert!(invalid.stdout.is_empty());
    }
}
