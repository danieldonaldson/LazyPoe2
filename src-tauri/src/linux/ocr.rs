//! Screen reading (Linux): one capture of the game's area with grim (Wayland screencopy), read
//! with Tesseract. Only on the user's key press; nothing is sent to the game.

use std::io::Write;
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::win::Rect;

#[derive(Clone, Debug, Serialize)]
pub struct Line {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// An image: BGRA pixels, top row first.
pub struct Image {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

/// Copies this part of the screen (layout pixels; the image is at scale 1, the same unit).
pub fn capture(area: Rect) -> Result<Image, String> {
    if area.width <= 0 || area.height <= 0 {
        return Err("Nothing to capture.".into());
    }
    let geometry = format!("{},{} {}x{}", area.left, area.top, area.width, area.height);
    let out = Command::new("grim")
        .args(["-g", &geometry, "-s", "1", "-t", "ppm", "-"])
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Screen capture failed (is grim installed?): {e}"))?;
    if !out.status.success() {
        return Err(format!("Screen capture failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let (width, height, rgb) = parse_ppm(&out.stdout).ok_or("Screen capture failed (unreadable image).")?;
    let mut pixels = Vec::with_capacity(width * height * 4);
    for p in rgb.chunks_exact(3) {
        pixels.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    Ok(Image { width: width as i32, height: height as i32, pixels })
}

/// A binary PPM (P6, 8 bits): width, height and its RGB bytes.
fn parse_ppm(data: &[u8]) -> Option<(usize, usize, &[u8])> {
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while data.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        if data[i] == b'#' {
            while *data.get(i)? != b'\n' {
                i += 1;
            }
            continue;
        }
        let start = i;
        while !data.get(i)?.is_ascii_whitespace() {
            i += 1;
        }
        fields.push(std::str::from_utf8(&data[start..i]).ok()?);
    }
    i += 1; // the single whitespace before the pixels
    if fields[0] != "P6" || fields[3] != "255" {
        return None;
    }
    let (w, h): (usize, usize) = (fields[1].parse().ok()?, fields[2].parse().ok()?);
    let rgb = data.get(i..i + w * h * 3)?;
    Some((w, h, rgb))
}

fn to_ppm(image: &Image) -> Vec<u8> {
    let mut out = format!("P6\n{} {}\n255\n", image.width, image.height).into_bytes();
    out.reserve((image.width * image.height * 3) as usize);
    for p in image.pixels.chunks_exact(4) {
        out.extend_from_slice(&[p[2], p[1], p[0]]);
    }
    out
}

fn tesseract_language(language: &str) -> &'static str {
    let installed = Command::new("tesseract").arg("--list-langs").output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    if language == "fr" && installed.lines().any(|l| l.trim() == "fra") { "fra" } else { "eng" }
}

/// Reads the text in the image, enlarged `scale` times first; boxes in the original image's
/// pixels, plus `origin`.
pub fn read(image: &Image, language: &str, scale: u32, origin: (i32, i32)) -> Result<Vec<Line>, String> {
    let scale = scale.clamp(1, 4) as i32;
    let big = if scale > 1 { enlarge(image, scale) } else { Image { width: image.width, height: image.height, pixels: image.pixels.clone() } };
    let mut child = Command::new("tesseract")
        .args(["stdin", "stdout", "-l", tesseract_language(language), "--psm", "11", "tsv"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Text recognition failed (is tesseract installed?): {e}"))?;
    let ppm = to_ppm(&big);
    let mut stdin = child.stdin.take().ok_or("Text recognition failed.")?;
    let writer = std::thread::spawn(move || stdin.write_all(&ppm));
    let out = child.wait_with_output().map_err(|e| format!("Text recognition failed: {e}"))?;
    let _ = writer.join();
    if !out.status.success() {
        return Err("Text recognition failed.".into());
    }
    Ok(parse_tsv(&String::from_utf8_lossy(&out.stdout), scale, origin))
}

/// Tesseract's TSV: one row per word; words of the same block, paragraph and line make a line.
fn parse_tsv(tsv: &str, scale: i32, origin: (i32, i32)) -> Vec<Line> {
    struct Acc {
        key: (i32, i32, i32),
        words: Vec<String>,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
    }
    let mut lines: Vec<Acc> = Vec::new();
    for row in tsv.lines().skip(1) {
        let f: Vec<&str> = row.split('\t').collect();
        if f.len() < 12 || f[0] != "5" {
            continue;
        }
        let text = f[11].trim();
        let conf: f32 = f[10].parse().unwrap_or(-1.0);
        if text.is_empty() || conf < 0.0 {
            continue;
        }
        let n = |i: usize| f[i].parse::<i32>().unwrap_or(0);
        let key = (n(2), n(3), n(4));
        let (x, y, w, h) = (n(6), n(7), n(8), n(9));
        match lines.last_mut().filter(|l| l.key == key) {
            Some(l) => {
                l.words.push(text.into());
                l.x0 = l.x0.min(x);
                l.y0 = l.y0.min(y);
                l.x1 = l.x1.max(x + w);
                l.y1 = l.y1.max(y + h);
            }
            None => lines.push(Acc { key, words: vec![text.into()], x0: x, y0: y, x1: x + w, y1: y + h }),
        }
    }
    lines
        .into_iter()
        .map(|l| Line {
            text: l.words.join(" "),
            x: origin.0 + l.x0 / scale,
            y: origin.1 + l.y0 / scale,
            width: (l.x1 - l.x0) / scale,
            height: (l.y1 - l.y0) / scale,
        })
        .collect()
}

/// Reads the image enlarged, then as it is, and keeps both reads' lines (see the Windows version).
pub fn read_both(image: &Image, language: &str, scale: u32, origin: (i32, i32)) -> Result<Vec<Line>, String> {
    let mut lines = read(image, language, scale, origin)?;
    if scale > 1 {
        let more = read(image, language, 1, origin).unwrap_or_default();
        let extra: Vec<Line> = more.into_iter().filter(|m| !lines.iter().any(|l| overlap(l, m))).collect();
        lines.extend(extra);
        lines.sort_by_key(|l| (l.y, l.x));
    }
    Ok(lines)
}

fn overlap(a: &Line, b: &Line) -> bool {
    let shared_h = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    let shared_w = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    shared_h * 2 > a.height.min(b.height) && shared_w > 0
}

fn enlarge(image: &Image, scale: i32) -> Image {
    let (w, h) = (image.width * scale, image.height * scale);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        let src_row = ((y / scale) * image.width * 4) as usize;
        let dst_row = (y * w * 4) as usize;
        for x in 0..w {
            let s = src_row + ((x / scale) * 4) as usize;
            let d = dst_row + (x * 4) as usize;
            pixels[d..d + 4].copy_from_slice(&image.pixels[s..s + 4]);
        }
    }
    Image { width: w, height: h, pixels }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ppm_round_trip() {
        let image = super::Image { width: 2, height: 1, pixels: vec![1, 2, 3, 255, 4, 5, 6, 255] };
        let ppm = super::to_ppm(&image);
        let (w, h, rgb) = super::parse_ppm(&ppm).unwrap();
        assert_eq!((w, h, rgb), (2, 1, &[3u8, 2, 1, 6, 5, 4][..]));
    }

    #[test]
    fn tsv_words_make_lines() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t10\t20\t30\t10\t90\tHello\n\
                   5\t1\t1\t1\t1\t2\t50\t22\t30\t10\t90\tworld\n\
                   5\t1\t2\t1\t1\t1\t10\t60\t30\t10\t90\tNext\n";
        let lines = super::parse_tsv(tsv, 2, (100, 0));
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!((lines[0].x, lines[0].y, lines[0].width, lines[0].height), (105, 10, 35, 6));
    }
}
