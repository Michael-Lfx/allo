use super::*;
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::types::ContentBlock;
use image::codecs::png::PngEncoder;
use image::{ImageBuffer, ImageEncoder, Rgb, Rgba};
use rpi_agent::AgentMessage;
use rpi_ai::types::{Content, UserContent, UserMessage};

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let seq = N.fetch_add(1, Ordering::Relaxed);
        let raw = std::env::temp_dir()
            .join(format!("flowy-mm-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raw);
        std::fs::create_dir_all(&raw).unwrap();
        let canon = std::fs::canonicalize(&raw).unwrap_or(raw);
        let txt = canon.to_string_lossy();
        Self(
            txt.strip_prefix(r"\\?\")
                .map_or_else(|| canon.clone(), PathBuf::from),
        )
    }
    fn put(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_png(path: &Path, wd: u32, ht: u32) {
    let img = ImageBuffer::from_fn(wd, ht, |px, py| {
        Rgba([(px % 256) as u8, (py % 256) as u8, 128, 255])
    });
    PngEncoder::new(&mut File::create(path).unwrap())
        .write_image(img.as_raw(), wd, ht, ExtendedColorType::Rgba8)
        .unwrap();
}

fn png_ihdr(wd: u32, ht: u32) -> Vec<u8> {
    let mut buf = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    buf.extend_from_slice(&wd.to_be_bytes());
    buf.extend_from_slice(&ht.to_be_bytes());
    buf.extend_from_slice(&[8, 2, 0, 0, 0]);
    let crc = buf[12..].iter().fold(!0u32, |mut acc, &byte| {
        acc ^= u32::from(byte);
        for _ in 0..8 {
            acc = (acc >> 1) ^ (0xEDB8_8320 & (0u32.wrapping_sub(acc & 1)));
        }
        acc
    });
    buf.extend_from_slice(&(!crc).to_be_bytes());
    buf
}

#[test]
fn prepares_png_webp_exif_jpeg_and_downscales_preserving_aspect() {
    let dir = Scratch::new("fmt");
    let (pp, wp, wp2) = (
        dir.0.join("s.png"),
        dir.0.join("s.webp"),
        dir.0.join("w.png"),
    );
    write_png(&pp, 64, 48);
    write_png(&wp2, 3136, 1568);
    let wimg = ImageBuffer::from_pixel(32, 24, Rgb([40_u8, 120, 220]));
    WebPEncoder::new_lossless(&mut File::create(&wp).unwrap())
        .encode(wimg.as_raw(), 32, 24, ExtendedColorType::Rgb8)
        .unwrap();
    let rimg = ImageBuffer::from_fn(40, 20, |px, _| {
        if px < 20 {
            Rgb([240, 10, 10])
        } else {
            Rgb([10, 10, 240])
        }
    });
    let jpg = encode_jpeg(&rimg, 95).unwrap();
    let exif = b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    let jp =
        dir.put("r.jpg", &[&jpg[..2], exif.as_slice(), &jpg[2..]].concat());

    let png = prepare_image_content(&pp, "image/png").unwrap();
    assert_eq!(
        (png.content.mime_type.as_str(), png.width, png.height),
        ("image/png", 64, 48)
    );
    assert!(!png.content.data.is_empty() && png.sha256.len() == 64);
    let webp = prepare_image_content(&wp, "image/webp").unwrap();
    assert_eq!(
        (webp.content.mime_type.as_str(), webp.width, webp.height),
        ("image/webp", 32, 24)
    );
    let rot = prepare_image_content(&jp, "image/jpeg").unwrap();
    assert_eq!(
        (rot.content.mime_type.as_str(), rot.width, rot.height),
        ("image/jpeg", 20, 40)
    );
    let raw = base64::engine::general_purpose::STANDARD
        .decode(&*rot.content.data)
        .unwrap();
    let dec = image::load_from_memory(&raw).unwrap().to_rgb8();
    let (top, bot) = (dec.get_pixel(10, 5), dec.get_pixel(10, 35));
    assert!(top[0] > 180 && top[2] < 60 && bot[2] > 180 && bot[0] < 60);
    let wide = prepare_image_content(&wp2, "image/png").unwrap();
    assert_eq!(
        (wide.width, wide.height),
        (MAX_IMAGE_LONG_EDGE, MAX_IMAGE_LONG_EDGE / 2)
    );
}

#[test]
fn jpeg_ladder_fallback_downscale_and_serde_zero_base64() {
    let mut st = 0x1234_5678_9ABC_DEF0_u64;
    let mut next_rgb = || {
        st = st.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        [(st >> 56) as u8, (st >> 48) as u8, (st >> 40) as u8]
    };
    let di =
        DynamicImage::ImageRgba8(ImageBuffer::from_fn(256, 256, |_, _| {
            let [rr, gg, bb] = next_rgb();
            Rgba([rr, gg, bb, 200])
        }));
    let mut pb = Vec::new();
    di.write_to(&mut Cursor::new(&mut pb), ImageFormat::Png)
        .unwrap();
    let lim = pb.len() / 3;
    let (mm, buf, wd, ht) =
        encode_within_budget(&di, ImageFormat::Png, lim).unwrap();
    assert!(mm == "image/jpeg" && buf.len() <= lim && (wd, ht) == (256, 256));

    let wide =
        DynamicImage::ImageRgb8(ImageBuffer::from_fn(1568, 1024, |_, _| {
            Rgb(next_rgb())
        }));
    let fl = encode_jpeg(&wide.to_rgb8(), 45).unwrap().len() - 1;
    let (fm, fb, fw, fh) =
        encode_within_budget(&wide, ImageFormat::Jpeg, fl).unwrap();
    assert!(
        fm == "image/jpeg"
            && fb.len() <= fl
            && fw == FALLBACK_IMAGE_LONG_EDGE
            && fh < 1024
    );
    let tiny = encode_within_budget(&di, ImageFormat::Jpeg, 32).unwrap_err();
    assert!(matches!(
        tiny,
        MultimodalError::EncodedPayloadTooLarge { .. }
    ));

    let blk = ContentBlock::Image {
        path: PathBuf::from("/tmp/session_attachments/s1/chart.png"),
        mime_type: "image/png".into(),
        display_name: "chart.png".into(),
        byte_len: 4200,
        width: Some(800),
        height: Some(600),
        sha256: Some("deadbeef".into()),
    };
    let js = serde_json::to_string(&blk).unwrap();
    assert!(
        js.contains("\"type\":\"image\"")
            && !js.contains("data:image")
            && !js.contains("base64")
    );
    assert_eq!(serde_json::from_str::<ContentBlock>(&js).unwrap(), blk);
}

#[test]
fn rejects_hostile_paths_oversized_oom_corrupt_mime_and_links() {
    use MultimodalError as E;
    let dir = Scratch::new("hostile");
    let err =
        |path: &Path, mime| prepare_image_content(path, mime).unwrap_err();
    for bad in [
        "",
        "relative/a.png",
        "http://x/a.png",
        r"\\evil\s\a.png",
        "//evil/s/a.png",
        "//tmp/a.png",
        "//var/a.png",
        r"\??\C:\a.png",
        "/??/C:/a.png",
        r"\\.\PhysicalDrive0",
        r"\\?\UNC\e\s\a.png",
        r"C:\t\CON.png",
    ] {
        assert!(
            matches!(err(Path::new(bad), "image/png"), E::UnsafePath),
            "{bad}"
        );
    }
    let e_svg = err(&dir.put("v.svg", b"<svg/>"), "image/svg+xml");
    assert!(matches!(e_svg, E::UnsupportedMime(_)));
    let e_bad = err(&dir.put("bad.png", b"not png"), "image/png");
    assert!(matches!(e_bad, E::UnsupportedFormat));
    let huge = dir.0.join("huge.png");
    File::create(&huge)
        .unwrap()
        .set_len(MAX_IMAGE_RAW_BYTES + 1)
        .unwrap();
    assert!(matches!(err(&huge, "image/png"), E::RawFileTooLarge { .. }));
    let e_dim = err(&dir.put("bd.png", &png_ihdr(20_000, 100)), "image/png");
    assert!(matches!(e_dim, E::DimensionsExceeded { .. } | E::Decode(_)));
    let e_px = err(&dir.put("bp.png", &png_ihdr(10_000, 10_000)), "image/png");
    assert!(matches!(e_px, E::PixelCountExceeded { .. } | E::Decode(_)));
    assert!(matches!(
        err(&dir.put("e.png", b""), "image/png"),
        E::EmptyFile
    ));

    let rdir = dir.0.join("real");
    std::fs::create_dir_all(&rdir).unwrap();
    let rpng = rdir.join("ok.png");
    write_png(&rpng, 24, 24);
    #[cfg(windows)]
    {
        let verb = std::fs::canonicalize(&rpng).unwrap();
        assert!(verb.to_string_lossy().starts_with(r"\\?\"));
        assert!(prepare_image_content(&verb, "image/png").is_ok());
        let junc = dir.0.join("junc");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&junc, &rdir])
            .status()
            .unwrap()
            .success();
        assert!(
            ok && matches!(
                err(&junc.join("ok.png"), "image/png"),
                E::UnsafePath
            )
        );
    }
    #[cfg(unix)]
    {
        let (leaf, dlink) = (dir.0.join("leaf.png"), dir.0.join("dlink"));
        std::os::unix::fs::symlink(&rpng, &leaf).unwrap();
        std::os::unix::fs::symlink(&rdir, &dlink).unwrap();
        assert!(matches!(err(&leaf, "image/png"), E::UnsafePath));
        assert!(matches!(
            err(&dlink.join("ok.png"), "image/png"),
            E::UnsafePath
        ));
    }
}

#[test]
fn window_enforces_caps_and_classifies_vision_400_strictly() {
    let mk = |lbl: &str, count: usize| {
        let mut blks = vec![Content::text(lbl)];
        for idx in 0..count {
            blks.push(Content::Image(ImageContent {
                kind: ImageContentType,
                data: Arc::from(format!("{lbl}-{idx}")),
                mime_type: "image/png".into(),
            }));
        }
        AgentMessage::User(UserMessage::new(UserContent::Blocks(blks), 0))
    };
    let mut msgs = vec![mk("T1", 1), mk("T2", 2), mk("T3", 3), mk("T4", 5)];
    apply_multimodal_window(&mut msgs, MultimodalWindowBudget::default());
    let cnt: Vec<usize> = msgs
        .iter()
        .map(|msg| match msg {
            AgentMessage::User(usr) => match &usr.content {
                UserContent::Blocks(blks) => blks
                    .iter()
                    .filter(|blk| matches!(blk, Content::Image(_)))
                    .count(),
                UserContent::Text(_) => 0,
            },
            _ => 0,
        })
        .collect();
    assert_eq!(cnt, vec![0, 0, 2, 4]);
    for msg in &msgs[..2] {
        let AgentMessage::User(usr) = msg else {
            panic!("user")
        };
        let UserContent::Text(txt) = &usr.content else {
            panic!("text")
        };
        assert!(txt.contains("omitted"));
    }
    for (msg, want) in [
        (
            "http error 400: invalid_request_error: image_url is not supported",
            true,
        ),
        (
            "http error 400: model does not support vision or multimodal input",
            true,
        ),
        (
            "http error 400: content: invalid type: sequence, expected a string",
            true,
        ),
        ("status 400 bad request: image input is not supported", true),
        ("http error 400: context_length_exceeded", false),
        ("http error 400: invalid tool_choice parameter", false),
        (
            "http error 500: internal server error near image_url",
            false,
        ),
        (
            "http error 429: rate limit exceeded for vision model",
            false,
        ),
        ("http error 401: invalid api key for vision", false),
    ] {
        assert_eq!(is_vision_unsupported_400_error(msg), want, "{msg}");
    }
}
