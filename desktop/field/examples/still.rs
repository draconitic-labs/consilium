//! One frame of the empty chat's cluster, centred in a square, with nothing
//! laid over it: the source of the app's icon and logo
//! (`desktop/icons/cluster/make_icon.py`).
//!
//! cargo run --release -p consilium-field --example still -- 1120 out.ppm [frames] [scale]
//!
//! Each run is a new web (the field seeds itself from the clock).

use consilium_field::{Field, Mood, Scene};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let s: usize = args.first().and_then(|a| a.parse().ok()).unwrap_or(1600);
    let path = args.get(1).cloned().unwrap_or_else(|| "still.ppm".into());
    let frames: usize = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(500);
    let scale: f32 = args.get(3).and_then(|a| a.parse().ok()).unwrap_or(1.0);
    let mut field = Field::new(s as u32, s as u32, scale);
    field.set_scene(Scene::Empty {
        center: (s as f32 * 0.5, s as f32 * 0.5),
        radius: s as f32 * 0.27,
    });
    field.show(Mood::Idle);
    let mut out = vec![0u32; s * s];
    let dt = Duration::from_millis(16);
    field.frame(dt, &mut out, s);
    field.settle();
    for _ in 0..frames {
        field.frame(dt, &mut out, s);
    }
    let mut ppm = format!("P6\n{s} {s}\n255\n").into_bytes();
    for p in &out {
        ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    std::fs::write(&path, ppm).expect("write frame");
}
