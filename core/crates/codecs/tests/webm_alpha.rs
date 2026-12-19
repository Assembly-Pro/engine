//! WebM VP9 with alpha (`AlphaMode` 1: a second VP9 stream in each block's BlockAdditional):
//! frames decode with an alpha plane taken from the alpha stream's luma; the colour planes equal
//! ffmpeg's decode, and a WebM without alpha still decodes exactly as before (no alpha plane).

mod common;

use assembly_frame::PixelData;
use assembly_media::{FrameRequest, MediaSource};
use assembly_time::Tick;
use common::*;

const W: usize = 64;
const H: usize = 48;

fn frame(src: &dyn MediaSource, i: usize) -> assembly_frame::VideoFrame {
    src.video_frame(FrameRequest::full(Tick::from_seconds_f64(i as f64 / 12.0))).unwrap().to_cpu()
}

#[test]
fn vp9_alpha_stream_becomes_the_alpha_plane() {
    let ff = assembly_testkit::require_ffmpeg!();
    // left half opaque, right half transparent; the colour is a moving test pattern
    let src = "testsrc2=size=64x48:rate=12:duration=1,format=yuva420p,geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='if(lt(X,32),255,0)'";
    let Some(alpha) = fixture(&ff, "vp9-alpha.webm", &["-f", "lavfi", "-i", src, "-c:v", "libvpx-vp9", "-b:v", "200k", "-pix_fmt", "yuva420p"]) else {
        return assembly_testkit::skip("webm_alpha", "ffmpeg cannot encode VP9 (libvpx) here");
    };
    let Some(plain) = fixture(&ff, "vp9-plain.webm", &["-f", "lavfi", "-i", "testsrc2=size=64x48:rate=12:duration=1", "-c:v", "libvpx-vp9", "-b:v", "200k"])
    else {
        return assembly_testkit::skip("webm_alpha", "ffmpeg cannot encode VP9 (libvpx) here");
    };
    for (path, has_alpha) in [(alpha, true), (plain, false)] {
        let src = assembly_codecs::open_bytes("clip.webm", bytes(&path)).unwrap();
        assert_eq!(src.info().video.as_ref().unwrap().has_alpha, has_alpha);
        // raw Y planes (yuv420p frames are W*H luma, then two quarter-size chroma planes)
        let yuv = ffmpeg_frames(&ff, &path, "yuv420p");
        let fsize = W * H * 3 / 2;
        // out of order on one source, like a timeline does
        for i in [5, 0, 1, 11] {
            let f = frame(&*src, i);
            let PixelData::Yuv8 { planes, alpha, .. } = &f.data else { panic!("8-bit planar") };
            let want = &yuv[i * fsize..i * fsize + W * H];
            let diff = planes[0].iter().zip(want).map(|(a, b)| a.abs_diff(*b)).max();
            assert_eq!(diff, Some(0), "{path:?} frame {i}: colour equals ffmpeg's decode");
            match alpha {
                Some(a) => {
                    assert!(has_alpha, "{path:?}: no alpha plane without an alpha stream");
                    assert_eq!(a.len(), W * H);
                    let (left, right) = (a[20 * W + 8], a[20 * W + 56]);
                    assert!(left > 245 && right < 10, "{path:?} frame {i}: opaque left, transparent right: {left} {right}");
                }
                None => assert!(!has_alpha, "{path:?} frame {i}: the alpha stream decodes into the frame"),
            }
        }
    }
}
