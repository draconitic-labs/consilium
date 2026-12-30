//! Typeset only math expressions, entirely in process. The original span
//! (including delimiters) remains the copy, accessibility and fallback text.
use latex_rust::{Dim, MathFont, MathStyle, PngOptions, layout_with_em_size_pt, parse, render_png};
use std::{cell::RefCell, collections::HashMap};
use wisp::{Color, geom::Size, image::Image};

#[derive(Clone)]
pub(super) struct Formula {
    pub image: Image,
    pub size: Size,
    pub baseline: f32,
}

// The last paragraph changes on every token. Keep completed formulas across
// those layouts and window resizes, including failed parses.
#[derive(Default)]
struct Cache {
    entries: HashMap<(String, bool, i64, Color), Option<Formula>>,
    pixels: usize,
}

thread_local! {
    static FONT: Option<MathFont> = MathFont::stix_two_math().ok();
    static CACHE: RefCell<Cache> = RefCell::default();
}

pub(super) fn formula(
    source: &str,
    display: bool,
    size: f32,
    ink: Color,
    width: f32,
) -> Option<Formula> {
    if source.len() > 4096 || width <= 0.0 {
        return None;
    }
    // Match the x-height of the surrounding sans face. Display equations
    // have a little more room for scripts, radicals and fractions.
    let em = (size * if display { 1.35 } else { 1.16 }).round() as i64;
    let key = (source.to_owned(), display, em, ink);
    let mut result = CACHE.with_borrow_mut(|cache| {
        if let Some(hit) = cache.entries.get(&key) {
            return hit.clone();
        }
        let result = FONT.with(|font| typeset(font.as_ref()?, source, display, em, ink));
        let pixels = result.as_ref().map_or(0, |f| f.image.pixels().len());
        if cache.entries.len() >= 256 || cache.pixels + pixels > 4 * 1024 * 1024 {
            cache.entries.clear();
            cache.pixels = 0;
        }
        cache.pixels += pixels;
        cache.entries.insert(key, result.clone());
        result
    })?;
    if result.size.w > width {
        let scale = width / result.size.w;
        result.size = Size::new(width, result.size.h * scale);
        result.baseline *= scale;
    }
    Some(result)
}

fn typeset(font: &MathFont, source: &str, display: bool, em: i64, ink: Color) -> Option<Formula> {
    let ast = parse(source).ok()?;
    let style = if display {
        MathStyle::Display
    } else {
        MathStyle::Text
    };
    let options = PngOptions {
        font_size_pt: Dim::from_i64(em),
        dpi: Dim::from_i64(144), // Two samples per logical pixel on each axis.
        color: latex_rust::Color::rgb(ink.r, ink.g, ink.b),
        ..Default::default()
    };
    let tree = layout_with_em_size_pt(&ast, font, style, &options.font_size_pt).ok()?;
    // Check dimensions before allocating a raster, including explicit TeX lengths.
    let pixels = |d: &Dim| (d * &Dim::from_i64(2 * em)).ceil_to_u32().ok();
    let w = pixels(&tree.width)?;
    let h = pixels(&(&tree.height + &tree.depth))?;
    if !(1..=8192).contains(&w) || !(1..=2048).contains(&h) || w * h > 1024 * 1024 {
        return None;
    }
    let image = Image::from_png(&render_png(&tree, font, &options).ok()?).ok()?;
    Some(Formula {
        image,
        size: Size::new(w as f32 / 2.0, h as f32 / 2.0),
        baseline: f32::from_bits(tree.height.to_ieee32_bits()) * em as f32,
    })
}
