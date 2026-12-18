use flowy_media_gateway::{
    ImageRequest, VideoImage, VideoRequest, build_image_body, build_video_body,
    retry_delay_secs,
};
use serde_json::json;

fn image(model: &str, prompt: &str, urls: &[&str]) -> ImageRequest {
    ImageRequest {
        model: model.to_string(),
        prompt: prompt.to_string(),
        image_urls: urls.iter().map(|url| (*url).to_string()).collect(),
        size: String::new(),
        extra: json!({}),
    }
}

#[test]
fn seedream_uses_a_top_level_prompt_and_no_watermark() {
    let body = build_image_body(&image(
        "flowy/doubao-seedream-4-0",
        "a bookshop",
        &["https://cdn.example/a.png"],
    ));
    assert_eq!(
        body["prompt"],
        "a bookshop Keep the same character identity, face, outfit, and style."
    );
    assert_eq!(body["image"][0], "https://cdn.example/a.png");
    assert_eq!(body["watermark"], false);
    assert_eq!(body["size"], "2K");
    assert_eq!(body["sequential_image_generation"], "disabled");
    assert!(body.get("input").is_none());
}

#[test]
fn seedream_pro_omits_sequential_generation() {
    let body =
        build_image_body(&image("flowy/seedream-5.0-pro", "poster", &[]));
    assert!(body.get("sequential_image_generation").is_none());
    assert_eq!(body["watermark"], false);
}

#[test]
fn seedream_flash_omits_sequential_generation() {
    let body = build_image_body(&image(
        "AIPC-doubao-seedream-5-0-flash-260915",
        "poster",
        &[],
    ));
    assert!(body.get("sequential_image_generation").is_none());
    assert_eq!(body["size"], "2K");
}

#[test]
fn seedream_lite_keeps_sequential_generation() {
    let body = build_image_body(&image(
        "AIPC-doubao-seedream-5-0-lite-260128",
        "poster",
        &[],
    ));
    assert_eq!(body["sequential_image_generation"], "disabled");
}

#[test]
fn zimage_uses_one_text_part_and_no_image() {
    let body = build_image_body(&image(
        "flowy/z-image-turbo",
        "rain",
        &["https://cdn.example/a.png"],
    ));
    let content = &body["input"]["messages"][0]["content"];
    assert_eq!(content.as_array().map(Vec::len), Some(1));
    assert_eq!(
        content[0]["text"],
        "rain Keep the same character identity, face, outfit, and style."
    );
    assert_eq!(body["parameters"]["watermark"], false);
    assert_eq!(body["parameters"]["size"], "1280*720");
}

#[test]
fn video_families_keep_their_shapes() {
    let seedance = build_video_body(&VideoRequest {
        model: "flowy/doubao-seedance-1-0-pro".into(),
        prompt: "rain, no spoken dialogue".into(),
        duration: Some(5),
        aspect_ratio: "16:9".into(),
        resolution: Some("720p".into()),
        watermark: false,
        generate_audio: Some(true),
        return_last_frame: Some(true),
        images: vec![VideoImage {
            url: "https://cdn.example/frame.png".into(),
            role: "first_frame".into(),
        }],
        audios: vec!["https://cdn.example/a.wav".into()],
        videos: Vec::new(),
    });
    assert_eq!(seedance["content"][0]["type"], "text");
    assert_eq!(seedance["generate_audio"], true);
    assert_eq!(seedance["return_last_frame"], true);
    assert_eq!(seedance["content"][2]["role"], "reference_audio");
    assert_eq!(seedance["content"][1]["role"], "first_frame");
    assert_eq!(seedance["watermark"], false);
    assert_eq!(seedance["app"], "flowymes");

    let minimax = build_video_body(&VideoRequest {
        model: "flowy/MiniMax-H3".into(),
        prompt: "silent rain".into(),
        duration: Some(99),
        aspect_ratio: "auto".into(),
        resolution: Some("1080p".into()),
        watermark: false,
        generate_audio: None,
        return_last_frame: None,
        images: Vec::new(),
        audios: Vec::new(),
        videos: Vec::new(),
    });
    assert!(minimax.get("generate_audio").is_none());
    assert!(minimax.get("return_last_frame").is_none());
    assert_eq!(minimax["resolution"], "2K");
    assert_eq!(minimax["duration"], 15);
    assert_eq!(minimax["ratio"], "16:9");
    assert!(minimax.get("watermark").is_none());
    assert!(minimax.get("aigc_watermark").is_none());

    let wan = build_video_body(&VideoRequest {
        model: "flowy/wan3.0-video".into(),
        prompt: "silent street".into(),
        duration: Some(1),
        aspect_ratio: "9:16".into(),
        resolution: Some("480p".into()),
        watermark: false,
        generate_audio: Some(false),
        return_last_frame: None,
        images: vec![VideoImage {
            url: "https://cdn.example/frame.png".into(),
            role: "first_frame".into(),
        }],
        audios: vec!["https://cdn.example/a.wav".into()],
        videos: Vec::new(),
    });
    assert_eq!(wan["input"]["prompt"], "silent street");
    assert_eq!(wan["input"]["media"].as_array().map(Vec::len), Some(1));
    assert_eq!(wan["input"]["media"][0]["type"], "first_frame");
    assert_eq!(wan["parameters"]["resolution"], "480P");
    assert_eq!(wan["parameters"]["ratio"], "adaptive");
    assert_eq!(wan["parameters"]["duration"], 2);
    assert_eq!(wan["parameters"]["watermark"], false);
    assert_eq!(wan["parameters"]["audio"], false);
}

#[test]
fn sensitive_502_is_not_retried_and_other_502s_back_off() {
    let safety = "HTTP 502 InputTextSensitiveContentDetected";
    assert_eq!(retry_delay_secs(1, 502, safety), None);
    assert_eq!(retry_delay_secs(1, 502, "bad gateway"), Some(1));
    assert_eq!(retry_delay_secs(2, 503, "unavailable"), Some(2));
    assert_eq!(retry_delay_secs(3, 504, "timeout"), Some(4));
    assert_eq!(retry_delay_secs(4, 502, "bad gateway"), None);
    assert_eq!(retry_delay_secs(1, 400, "bad request"), None);
}
