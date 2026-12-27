//! Book export: plain text, Word (DOCX), and PDF - all from the same DB rows.
//! No new dependencies: DOCX is a zip of two XML parts; PDF is a hand-rolled
//! Helvetica writer (ASCII/WinAnsi only, wraps at ~92 chars).
use std::fs;
use std::io::Write;
use std::path::Path;

use rusqlite::Connection;

pub struct PageRow {
    pub chapter: String,
    pub title: String,
    pub text: String,
}

/// Flatten a book into an ordered list of pages.
pub fn collect(conn: &Connection, book_id: i64) -> Result<(String, String, String, Vec<PageRow>), String> {
    let (title, author, description): (String, String, String) = conn
        .query_row(
            "SELECT title, author, COALESCE(description, '') FROM books WHERE id = ?1",
            [book_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| format!("book {book_id}: {e}"))?;
    let mut stmt = conn
        .prepare(
            "SELECT c.title, p.title, p.text
             FROM pages p JOIN chapters c ON c.id = p.chapter_id
             WHERE c.book_id = ?1
             ORDER BY c.idx, p.idx",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([book_id], |r| {
            Ok(PageRow {
                chapter: r.get(0)?,
                title: r.get(1)?,
                text: r.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok((title, author, description, rows))
}

pub fn write_txt(dest: &Path, title: &str, author: &str, description: &str, rows: &[PageRow]) -> Result<(), String> {
    let mut out = String::new();
    out.push_str(title);
    out.push_str("\n\n");
    if !author.is_empty() {
        out.push_str(&format!("oleh {}\n\n", author));
    }
    if !description.is_empty() {
        out.push_str(description);
        out.push_str("\n\n");
    }
    out.push_str("---\n\n");
    let mut last_chapter = String::new();
    for row in rows {
        if row.chapter != last_chapter {
            out.push_str(&format!("\n{}\n\n", row.chapter));
            last_chapter = row.chapter.clone();
        }
        out.push_str(&format!("{}\n\n{}\n\n", row.title, row.text.replace("\r\n", "\n")));
    }
    fs::write(dest, out).map_err(|e| format!("write {}: {e}", dest.display()))
}

fn esc_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// One paragraph with optional bold/size styling.
fn docx_para(text: &str, size: u32, bold: bool) -> String {
    let mut runs = String::new();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            runs.push_str("<w:r><w:br/></w:r>");
        }
        runs.push_str(&format!(
            "<w:r><w:rPr>{}</w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r>",
            if bold {
                format!("<w:b/><w:sz w:val=\"{}\"/>", size * 2)
            } else {
                format!("<w:sz w:val=\"{}\"/>", size * 2)
            },
            esc_xml(line)
        ));
    }
    format!("<w:p><w:pPr><w:spacing w:after=\"120\"/></w:pPr>{}</w:p>", runs)
}

pub fn write_docx(dest: &Path, title: &str, author: &str, description: &str, rows: &[PageRow]) -> Result<(), String> {
    let mut body = String::new();
    body.push_str(&docx_para(title, 20, true));
    if !author.is_empty() {
        body.push_str(&docx_para(&format!("oleh {}", author), 11, false));
    }
    if !description.is_empty() {
        body.push_str(&docx_para(description, 11, false));
    }
    let mut last_chapter = String::new();
    for row in rows {
        if row.chapter != last_chapter {
            body.push_str(&docx_para(&row.chapter, 15, true));
            last_chapter = row.chapter.clone();
        }
        body.push_str(&docx_para(&row.title, 12, true));
        body.push_str(&docx_para(&row.text.replace("\r\n", "\n"), 11, false));
    }
    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:body></w:document>"#,
        body
    );
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;

    let file = fs::File::create(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, body) in [
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", rels),
        ("word/document.xml", document.as_str()),
    ] {
        zip.start_file(name, opt).map_err(|e| e.to_string())?;
        zip.write_all(body.as_bytes()).map_err(|e| e.to_string())?;
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

// ---- PDF -------------------------------------------------------------------

/// Helvetica-ish width table is overkill: use a fixed average glyph width.
const PDF_CHARS_PER_LINE: usize = 92;
const PDF_LINES_PER_PAGE: usize = 46;

fn pdf_esc(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        match ch {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            c if (c as u32) < 32 => out.push(' '),
            c if (c as u32) < 256 => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

fn wrap(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.replace("\r\n", "\n").split('\n') {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if cur.len() + word.len() + 1 > PDF_CHARS_PER_LINE {
                lines.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(word);
        }
        lines.push(cur);
    }
    lines
}

pub fn write_pdf(dest: &Path, title: &str, author: &str, description: &str, rows: &[PageRow]) -> Result<(), String> {
    // Build the logical text stream, then paginate.
    let mut lines: Vec<(String, u32)> = Vec::new(); // (text, font size)
    lines.push((title.to_string(), 22));
    if !author.is_empty() {
        lines.push((format!("oleh {}", author), 12));
    }
    if !description.is_empty() {
        lines.push((String::new(), 11));
        for l in wrap(description) {
            lines.push((l, 11));
        }
    }
    lines.push((String::new(), 11));
    let mut last_chapter = String::new();
    for row in rows {
        if row.chapter != last_chapter {
            lines.push((String::new(), 11));
            lines.push((row.chapter.clone(), 16));
            last_chapter = row.chapter.clone();
        }
        lines.push((row.title.clone(), 13));
        for l in wrap(&row.text) {
            lines.push((l, 11));
        }
        lines.push((String::new(), 11));
    }

    let mut pages: Vec<Vec<(String, u32)>> = Vec::new();
    let mut cur: Vec<(String, u32)> = Vec::new();
    let mut used = 0usize;
    for (text, size) in lines {
        let cost = if size >= 16 { 2 } else { 1 };
        if used + cost > PDF_LINES_PER_PAGE {
            pages.push(std::mem::take(&mut cur));
            used = 0;
        }
        cur.push((text, size));
        used += cost;
    }
    if !cur.is_empty() || pages.is_empty() {
        pages.push(cur);
    }

    // Objects: 1 catalog, 2 pages, 3 font, then (page, content) pairs.
    let mut objects: Vec<String> = Vec::new();
    let page_ids: Vec<usize> = (0..pages.len()).map(|i| 4 + i * 2).collect();
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
    let kids: Vec<String> = page_ids.iter().map(|id| format!("{id} 0 R")).collect();
    objects.push(format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.join(" "),
        pages.len()
    ));
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string());

    for (i, page) in pages.iter().enumerate() {
        let mut stream = String::from("BT\n");
        let mut y = 780;
        for (text, size) in page {
            stream.push_str(&format!(
                "/F1 {} Tf 1 0 0 1 56 {} Tm ({}) Tj\n",
                size,
                y,
                pdf_esc(text)
            ));
            y -= if *size >= 16 { 30 } else { 16 };
        }
        stream.push_str("ET\n");
        let content_id = page_ids[i] + 1;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{}endstream",
            stream.len(),
            stream
        ));
    }

    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (idx, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", idx + 1, body));
    }
    let xref_pos = pdf.len();
    pdf.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
    pdf.push_str("0000000000 65535 f \n");
    for off in offsets {
        pdf.push_str(&format!("{:010} 00000 n \n", off));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        objects.len() + 1,
        xref_pos
    ));
    fs::write(dest, pdf.as_bytes()).map_err(|e| format!("write {}: {e}", dest.display()))
}

pub fn run(conn: &Connection, book_id: i64, format: &str, dest: &Path) -> Result<String, String> {
    let (title, author, description, rows) = collect(conn, book_id)?;
    match format {
        "txt" => write_txt(dest, &title, &author, &description, &rows)?,
        "docx" => write_docx(dest, &title, &author, &description, &rows)?,
        "pdf" => write_pdf(dest, &title, &author, &description, &rows)?,
        other => return Err(format!("unsupported export format: {other}")),
    }
    Ok(dest.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        let book = crate::db::create_book(&conn, "Uji Buku", "SHL", None).unwrap();
        crate::db::update_book_description(&conn, book, "Sinopsis uji.").unwrap();
        let ch = crate::db::add_chapter(&conn, book, 0, "Bab Satu").unwrap();
        crate::db::add_page(&conn, ch, 0, "Halaman A", "Paragraf pertama. Paragraf kedua!").unwrap();
        crate::db::add_page(&conn, ch, 1, "Halaman B", "Teks dengan (tanda) \\ miring.").unwrap();
        conn
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("hale_export_tests");
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn exports_all_three_formats() {
        let conn = seed();
        for fmt in ["txt", "docx", "pdf"] {
            let dest = tmp(&format!("buku.{fmt}"));
            run(&conn, 1, fmt, &dest).unwrap();
            let bytes = std::fs::read(&dest).unwrap();
            assert!(bytes.len() > 100, "{fmt} too small: {}", bytes.len());
            match fmt {
                "txt" => assert!(String::from_utf8_lossy(&bytes).contains("Bab Satu")),
                "docx" => assert_eq!(&bytes[..2], b"PK", "docx must be a zip"),
                "pdf" => assert!(bytes.starts_with(b"%PDF-1.4")),
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn unknown_format_is_rejected() {
        let conn = seed();
        assert!(run(&conn, 1, "rtf", &tmp("x.rtf")).is_err());
    }

    /// Optional real-data check: set HALE_EXPORT_DB to a hale-story.db path.
    #[test]
    fn exports_a_real_book_when_available() {
        let Ok(db_path) = std::env::var("HALE_EXPORT_DB") else {
            return;
        };
        let conn = Connection::open(db_path).unwrap();
        let (title, _author, _desc, rows) = collect(&conn, 1).unwrap();
        assert!(!rows.is_empty(), "book 1 has no pages");
        for fmt in ["txt", "docx", "pdf"] {
            let dest = tmp(&format!("real.{fmt}"));
            run(&conn, 1, fmt, &dest).unwrap();
            let size = std::fs::metadata(&dest).unwrap().len();
            assert!(size > 1000, "{fmt} suspiciously small: {size}");
            println!("{title} -> {fmt}: {size} bytes");
        }
    }
}
