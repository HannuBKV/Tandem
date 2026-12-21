//! CPU 3D-thumbnail benchmark: software rasterizer throughput for meshes of
//! increasing size plus OBJ parse time. Run with:
//!
//!     cargo run --release --example bench_model3d
//!
//! The numbers decide whether GPU acceleration is warranted; see README.

use std::time::Instant;

use tandem::model3d::{Mesh, THUMB_HEIGHT, THUMB_WIDTH, parse_obj, render_mesh};

fn cpu_model() -> String {
    let text = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    for line in text.lines() {
        if let Some((key, value)) = line.split_once(':')
            && key.trim() == "model name"
        {
            return value.trim().to_string();
        }
    }
    "unknown CPU".to_string()
}

/// Grid of `n` x `n` quads (2 * n * n triangles, wavy in Z so shading varies).
fn grid_mesh(n: usize) -> Mesh {
    let mut vertices = Vec::with_capacity((n + 1) * (n + 1));
    for y in 0..=n {
        for x in 0..=n {
            let fx = x as f32 / n as f32 * 2.0 - 1.0;
            let fy = y as f32 / n as f32 * 2.0 - 1.0;
            let z = 0.18 * (fx * 6.0).sin() * (fy * 5.0).cos();
            vertices.push([fx, fy, z]);
        }
    }
    let mut triangles = Vec::with_capacity(2 * n * n);
    for y in 0..n {
        for x in 0..n {
            let i = (y * (n + 1) + x) as u32;
            let right = i + 1;
            let down = i + (n as u32 + 1);
            let diagonal = down + 1;
            triangles.push([i, right, diagonal]);
            triangles.push([i, diagonal, down]);
        }
    }
    Mesh {
        vertices,
        triangles,
    }
}

fn grid_obj(n: usize) -> String {
    let mut text = String::from("# benchmark grid\n");
    for y in 0..=n {
        for x in 0..=n {
            let fx = x as f32 / n as f32 * 2.0 - 1.0;
            let fy = y as f32 / n as f32 * 2.0 - 1.0;
            let z = 0.18 * (fx * 6.0).sin() * (fy * 5.0).cos();
            text.push_str(&format!("v {fx:.5} {fy:.5} {z:.5}\n"));
        }
    }
    for y in 0..n {
        for x in 0..n {
            let i = y * (n + 1) + x + 1;
            let right = i + 1;
            let down = i + n + 1;
            let diagonal = down + 1;
            text.push_str(&format!("f {i} {right} {diagonal}\n"));
            text.push_str(&format!("f {i} {diagonal} {down}\n"));
        }
    }
    text
}

fn main() {
    println!("CPU: {}", cpu_model());
    println!(
        "Thumbnail: {THUMB_WIDTH}x{THUMB_HEIGHT} RGBA, CPU software rasterizer, single thread\n"
    );
    println!(
        "{:>10} {:>10} {:>12} {:>14} {:>12}",
        "vertices", "triangles", "render (ms)", "triangles/s", "pixels/ms"
    );
    for n in [32usize, 64, 100, 150, 220, 316] {
        let mesh = grid_mesh(n);
        // Warm up once, then time three runs and keep the best.
        let pixels = render_mesh(&mesh, THUMB_WIDTH, THUMB_HEIGHT).expect("render");
        assert_eq!(pixels.len(), (THUMB_WIDTH * THUMB_HEIGHT * 4) as usize);
        let mut best_ms = f64::INFINITY;
        for _ in 0..3 {
            let start = Instant::now();
            let _ = render_mesh(&mesh, THUMB_WIDTH, THUMB_HEIGHT).expect("render");
            best_ms = best_ms.min(start.elapsed().as_secs_f64() * 1000.0);
        }
        let tris = mesh.triangles.len() as f64;
        let pixels_ms = (THUMB_WIDTH as f64 * THUMB_HEIGHT as f64) / best_ms;
        println!(
            "{:>10} {:>10} {:>12.1} {:>14.0} {:>12.0}",
            mesh.vertices.len(),
            mesh.triangles.len(),
            best_ms,
            tris / (best_ms / 1000.0),
            pixels_ms
        );
    }

    println!("\nOBJ parsing (text -> Mesh):");
    println!(
        "{:>10} {:>10} {:>14}",
        "vertices", "triangles", "parse (ms)"
    );
    for n in [50usize, 100, 150] {
        let text = grid_obj(n);
        let start = Instant::now();
        let mesh = parse_obj(&text).expect("parse obj");
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{:>10} {:>10} {:>14.1}  (source {} KiB)",
            mesh.vertices.len(),
            mesh.triangles.len(),
            ms,
            text.len() / 1024
        );
    }
}
