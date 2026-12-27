use maneki_native::atlas::{load, Display, Request};
use std::path::Path;
const TEST_ROOT: &str = if cfg!(feature = "vp9") {
    "target/vp9"
} else {
    "target/atlas"
};
#[cfg(feature = "vp9")]
const INDEX_RAW: &str = include_str!("../target/vp9-index.json");
#[cfg(not(feature = "vp9"))]
const INDEX_RAW: &str = include_str!("../target/native-index.json");

#[cfg(feature = "vp9")]
#[test]
fn release_decoder_reads_original_color_and_alpha_streams() {
    let request = Request::new("starlight-neko", "run", 384, false);
    let clip = load(Path::new("target/vp9"), &request).expect("VP9 alpha");
    assert_eq!(clip.frame_count(), 48);
    let mut pixels = vec![0; 384 * 384];
    for i in 0..48 {
        assert!(clip.paint(i, &mut pixels));
        assert_eq!(pixels[0], 0);
        assert!(pixels.iter().any(|p| p >> 24 == 255));
        assert!(pixels.iter().any(|p| (16..210).contains(&(p >> 24))));
        assert!(pixels.iter().all(|p| [0, 8, 16]
            .iter()
            .all(|shift| ((p >> shift) & 255) <= p >> 24)));
    }
}

#[test]
fn idle_is_transparent_clickable_and_keeps_the_original_frame_rate() {
    let request = Request::new("starlight-neko", "idle", 336, false);
    let clip = load(Path::new(TEST_ROOT), &request).unwrap();
    assert_eq!(clip.frame_count(), 108);
    let mut frame = vec![u32::MAX; 336 * 336];
    clip.paint(0, &mut frame);
    assert_eq!(frame[0], 0);
    assert_eq!(frame[336 * 336 - 1], 0);
    assert!(frame[168 * 336 + 168] >> 24 > 240);
    assert!(frame.iter().any(|&p| (16..230).contains(&(p >> 24))));
    let original = frame.clone();
    clip.paint(27, &mut frame);
    assert_ne!(original, frame);
    clip.paint(108, &mut frame);
    assert_eq!(original, frame);
}

#[test]
fn all_approved_characters_and_clips_decode_and_wrap() {
    let index: serde_json::Value = serde_json::from_str(INDEX_RAW).unwrap();
    for id in ["starlight-neko", "momo-monkey", "taro-dragon"] {
        let pack = index[id].as_object().unwrap();
        assert_eq!(pack.len(), 27);
        for (name, entry) in pack {
            let request = Request::new(id, name, 224, false);
            let clip = load(Path::new(TEST_ROOT), &request).expect(name);
            assert_eq!(
                clip.frame_count(),
                entry["frames"].as_u64().unwrap() as usize
            );
            let mut frame = vec![0u32; 224 * 224];
            for i in 0..clip.frame_count() {
                assert!(clip.paint(i, &mut frame));
                assert!(frame.iter().any(|&p| p >> 24 >= 240));
                assert_eq!(frame[0], 0);
                assert_eq!(frame[224 * 224 - 1], 0);
            }
        }
    }
}

#[test]
fn a_high_dpi_window_reuses_its_scaler_across_every_clip_loaded_in_the_background() {
    let mut display = Display::new(560).unwrap();
    let mut pixels = vec![0; 560 * 560];
    let index: serde_json::Value = serde_json::from_str(INDEX_RAW).unwrap();
    for (id, pack) in index.as_object().unwrap() {
        for name in pack.as_object().unwrap().keys() {
            let key = Request::new(id, name, 560, name == "walk");
            let clip = std::thread::spawn(move || load(Path::new(TEST_ROOT), &key))
                .join()
                .unwrap()
                .expect(name);
            for i in [0, clip.frame_count() / 2, clip.frame_count() - 1] {
                display.draw(&clip, i, &mut pixels).unwrap();
                assert_eq!(pixels[0], 0);
                assert_eq!(pixels[560 * 560 - 1], 0);
                assert!(pixels.iter().any(|&p| p >> 24 >= 240));
                assert!(pixels.iter().all(|&p| p == 0 || p >> 24 >= 16));
            }
        }
    }
}

#[test]
fn changing_dpi_cannot_write_a_stale_frame_and_mirroring_includes_the_silhouette() {
    let mut request = Request::new("momo-monkey", "walk", 280, false);
    let right = load(Path::new(TEST_ROOT), &request).unwrap();
    request.left = true;
    let left = load(Path::new(TEST_ROOT), &request).unwrap();
    let mut a = vec![0; 280 * 280];
    let mut b = a.clone();
    assert!(right.paint(7, &mut a));
    assert!(left.paint(7, &mut b));
    for line in a.chunks_mut(280) {
        line.reverse();
    }
    assert_eq!(a, b);
    assert!(!right.paint(0, &mut b[..224 * 224]));
    assert_eq!(a, b);
}

#[test]
fn reject_arbitrary_paths_and_corrupt_bytes_before_decode() {
    use std::fs;
    let root = Path::new(TEST_ROOT);
    let mut key = Request::new("starlight-neko", "../idle", 224, false);
    assert!(load(root, &key).is_none());
    key.clip = "walk".to_string();
    let name = if cfg!(feature = "vp9") {
        "starlight-neko.walk.vp9"
    } else {
        "starlight-neko.walk.png"
    };
    let mut data = fs::read(root.join(name)).unwrap();
    let len = data.len();
    // 修改文件尾部，即使解码器容忍损坏也必须拒绝。
    data[len - 1] ^= 1;
    let dir = std::env::temp_dir().join(format!("maneki-atlas-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join(name), &data).unwrap();
    assert!(load(&dir, &key).is_none());
    fs::remove_file(dir.join(name)).unwrap();
    fs::remove_dir(dir).unwrap();
}
