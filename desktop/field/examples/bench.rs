//! Times the field as the app runs it, and writes a frame to look at.
//! cargo run --release -p consilium-field --example bench -- 1920 1080 empty idle out.ppm [surge N]
//! Scene: `empty` (the cluster) or `chat`; mood: `idle` or `thinking`.
//! With `surge N`, a surge starts after the timing and the frame written is
//! the one N frames into it; the surge's frames are timed too.
//! Prints the median frame and the median of each pass. The app's veils
//! are laid as it lays them.
use consilium_field::{Field, Mark, Mood, Scene, Veil};
use std::time::{Duration, Instant};

fn median(v: Vec<f32>) -> f32 {
    quantile(v, 0.5)
}

fn quantile(mut v: Vec<f32>, q: f32) -> f32 {
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * q) as usize]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let w: usize = args.first().and_then(|a| a.parse().ok()).unwrap_or(1920);
    let h: usize = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(1080);
    let empty = args.get(2).is_none_or(|s| s != "chat");
    let mood = match args.get(3).map(String::as_str).unwrap_or("idle") {
        "thinking" => Mood::Thinking,
        "streaming" => Mood::Streaming,
        "tool" => Mood::Tool,
        _ => Mood::Idle,
    };
    let out_path = args.get(4).cloned();
    let mut field = Field::new(w as u32, h as u32, 1.0);
    field.set_scene(if empty {
        Scene::Empty {
            center: (w as f32 * 0.42, h as f32 * 0.46),
            radius: h as f32 * 0.27,
        }
    } else {
        Scene::CONVERSATION
    });
    field.show(mood);
    // The app's veils: the index column, and the ledger (empty) or the
    // conversation's backing.
    let (wf, hf) = (w as f32, h as f32);
    let index = Veil {
        x: 0.0,
        y: 52.0,
        w: 271.0,
        h: hf - 52.0,
        strength: 0.9,
        feather: (0.0, 0.0),
    };
    let other = if empty {
        Veil {
            x: wf - 420.0,
            y: 90.0,
            w: 360.0,
            h: hf - 300.0,
            strength: 0.82,
            feather: (32.0, 32.0),
        }
    } else {
        Veil {
            x: 272.0 + (wf - 272.0 - 1100.0) * 0.5,
            y: 52.0,
            w: 1100.0,
            h: hf - 52.0,
            strength: 0.94,
            feather: (96.0, 0.0),
        }
    };
    field.set_marks(&[Mark::Veil(index), Mark::Veil(other)]);
    let mut out = vec![0u32; w * h];
    let dt = Duration::from_millis(16);
    let started = Instant::now();
    field.frame(dt, &mut out, w);
    let first = started.elapsed().as_secs_f32() * 1000.0;
    let started = Instant::now();
    field.settle();
    let plate = started.elapsed().as_secs_f32() * 1000.0;
    // Into the formation, then time.
    for _ in 0..90 {
        field.frame(dt, &mut out, w);
    }
    // Three rounds, keeping the best median of each, and the tenth
    // percentile over all: the machine may be busy with other work, which
    // only ever adds time.
    let (mut frame, mut p) = (f32::MAX, [f32::MAX; 5]);
    let (mut all_frames, mut all_passes) = (Vec::new(), vec![Vec::new(); 5]);
    for _ in 0..3 {
        let (mut frames, mut passes) = (Vec::new(), vec![Vec::new(); 5]);
        for _ in 0..160 {
            let t = Instant::now();
            field.frame(dt, &mut out, w);
            frames.push(t.elapsed().as_secs_f32() * 1000.0);
            for (p, ms) in passes.iter_mut().zip(field.pass_ms()) {
                p.push(ms);
            }
        }
        all_frames.extend_from_slice(&frames);
        frame = frame.min(median(frames));
        for ((best, pass), all) in p.iter_mut().zip(passes).zip(all_passes.iter_mut()) {
            all.extend_from_slice(&pass);
            *best = best.min(median(pass));
        }
    }
    let low: Vec<f32> = all_passes.into_iter().map(|v| quantile(v, 0.1)).collect();
    println!(
        "{w}x{h} {} {mood:?}, {} particles: first {first:.1} ms (web and plate {plate:.0} ms more), then {:.2} ms",
        if empty { "empty" } else { "chat" },
        field.particle_count(),
        frame
    );
    println!(
        "  simulate {:.2} · trails {:.2} · bloom {:.2} · composite {:.2} · heads {:.2} ms",
        p[0], p[1], p[2], p[3], p[4]
    );
    println!(
        "  tenth percentile: frame {:.2} · {:.2} · {:.2} · {:.2} · {:.2} · {:.2} ms",
        quantile(all_frames, 0.1),
        low[0],
        low[1],
        low[2],
        low[3],
        low[4]
    );
    if let (Some("surge"), Some(n)) = (
        args.get(5).map(String::as_str),
        args.get(6).and_then(|a| a.parse::<usize>().ok()),
    ) {
        field.surge();
        let (mut frames, mut passes) = (Vec::new(), vec![Vec::new(); 5]);
        for _ in 0..n {
            let t = Instant::now();
            field.frame(dt, &mut out, w);
            frames.push(t.elapsed().as_secs_f32() * 1000.0);
            for (p, ms) in passes.iter_mut().zip(field.pass_ms()) {
                p.push(ms);
            }
        }
        let p: Vec<f32> = passes.into_iter().map(median).collect();
        println!(
            "  surge: {n} frames, median {:.2} ms, slowest {:.2} ms, at {:.2} of its height",
            median(frames.clone()),
            frames.iter().copied().fold(0.0, f32::max),
            field.surging()
        );
        println!(
            "    simulate {:.2} · trails {:.2} · bloom {:.2} · composite {:.2} · heads {:.2} ms",
            p[0], p[1], p[2], p[3], p[4]
        );
    }
    if let Some(path) = out_path {
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        for p in &out {
            ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
        }
        std::fs::write(&path, ppm).expect("write frame");
    }
}
