//! Solid SVG fills in bottom-up device coordinates. Complex paint servers,
//! filters and strokes continue through the existing resvg renderer.
use super::coverage::{self, Element, Point, Rule};
use resvg::{tiny_skia, usvg};
enum Draw {
    Shape(Shape),
    Begin,
    End(u8),
}
struct Shape {
    path: Vec<Element>,
    rule: Rule,
    rgba: [u8; 4],
    clip: Option<(Vec<Element>, Rule)>,
}

fn path(
    p: &tiny_skia::Path,
    t: tiny_skia::Transform,
    fit: (f64, f64),
    height: f64,
) -> Option<Vec<Element>> {
    use tiny_skia::PathSegment::*;
    let at = |q: tiny_skia::Point| {
        let (x, y) = (f64::from(q.x), f64::from(q.y));
        Point {
            x: (t.sx as f64 * x + t.kx as f64 * y + t.tx as f64) * fit.0,
            y: height - (t.ky as f64 * x + t.sy as f64 * y + t.ty as f64) * fit.1,
        }
    };
    let mut path = Vec::new();
    for segment in p.segments() {
        let segment = match segment {
            MoveTo(a) => Element::Move(at(a)),
            LineTo(a) => Element::Line(at(a)),
            CubicTo(a, b, c) => Element::Cubic(at(a), at(b), at(c)),
            QuadTo(a, b) => Element::Quadratic(at(a), at(b)),
            Close => Element::Close,
        };
        let within = |p: Point| p.x.abs() <= 8192. && p.y.abs() <= 8192.;
        if path.len() >= 512
            || !match segment {
                Element::Move(p) | Element::Line(p) => within(p),
                Element::Quadratic(a, b) => within(a) && within(b),
                Element::Cubic(a, b, c) => within(a) && within(b) && within(c),
                Element::Close => true,
            }
        {
            return None;
        }
        path.push(segment)
    }
    Some(path)
}
fn rule(p: &usvg::Path) -> Option<Rule> {
    Some(if p.fill()?.rule() == usvg::FillRule::EvenOdd {
        Rule::EvenOdd
    } else {
        Rule::NonZero
    })
}
pub(super) fn blend(p: &mut [u8], rgba: [u8; 4], coverage: u8) {
    let sample = |v: u8| (u16::from(v) * u16::from(coverage) + 127) / 255;
    let inverse = 255 - sample(rgba[3]);
    for (v, c) in p.iter_mut().zip(rgba) {
        *v = (sample(c) + (u16::from(*v) * inverse + 127) / 255).min(255) as u8;
    }
}
fn collect(
    g: &usvg::Group,
    fit: (f64, f64),
    height: f64,
    clip: Option<&(Vec<Element>, Rule)>,
    shapes: &mut Vec<Draw>,
    around: f64,
    depth: u8,
) -> Option<()> {
    if depth > 32
        || shapes.len() > 256
        || g.mask().is_some()
        || !g.filters().is_empty()
        || g.blend_mode() != usvg::BlendMode::Normal
    {
        return None;
    }
    let local;
    let clip = if let Some(c) = g.clip_path() {
        if c.clip_path().is_some() {
            return None;
        }
        let [usvg::Node::Path(p)] = c.root().children() else {
            return None;
        };
        local = (
            path(
                p.data(),
                g.abs_transform()
                    .pre_concat(c.transform())
                    .pre_concat(p.abs_transform()),
                fit,
                height,
            )?,
            rule(p)?,
        );
        if clip.is_some_and(|prev| *prev != local) {
            return None;
        }
        Some(&local)
    } else {
        clip
    };
    let opacity = g.opacity().get().to_string().parse::<f64>().ok()?;
    let layer = opacity != 1.;
    let alpha = around * opacity;
    if layer {
        shapes.push(Draw::Begin);
    }
    for node in g.children() {
        match node {
            usvg::Node::Group(g) => collect(g, fit, height, clip, shapes, alpha, depth + 1)?,
            usvg::Node::Path(p) if !p.is_visible() => {}
            usvg::Node::Path(p) => {
                let f = p.fill()?;
                let usvg::Paint::Color(c) = f.paint() else {
                    return None;
                };
                if shapes.len() >= 256 || p.paint_order() != usvg::PaintOrder::FillAndStroke {
                    return None;
                }
                let color = |c: &usvg::Color, a: f32| {
                    [c.red, c.green, c.blue, 255]
                        .map(|v| (v as f32 / 255. * (a * 255.)).round() as u8)
                };
                shapes.push(Draw::Shape(Shape {
                    path: path(p.data(), p.abs_transform(), fit, height)?,
                    rule: rule(p)?,
                    rgba: color(c, f.opacity().get()),
                    clip: clip.cloned(),
                }));
                if let Some(stroke) = p.stroke() {
                    let usvg::Paint::Color(c) = stroke.paint() else {
                        return None;
                    };
                    if stroke.dasharray().is_some() {
                        return None;
                    }
                    let outline = p.data().stroke(&stroke.to_tiny_skia(), 1.)?;
                    shapes.push(Draw::Shape(Shape {
                        path: path(&outline, p.abs_transform(), fit, height)?,
                        rule: Rule::NonZero,
                        rgba: color(c, stroke.opacity().get()),
                        clip: clip.cloned(),
                    }));
                }
            }
            _ => return None,
        }
    }
    if layer {
        shapes.push(Draw::End((alpha * 255.).round() as u8));
    }
    Some(())
}
pub(crate) fn render(
    tree: &usvg::Tree,
    pix: &mut tiny_skia::Pixmap,
    size: (f64, f64),
    glyph: Option<(&str, f64)>,
) -> bool {
    let (w, h) = (pix.width() as usize, pix.height() as usize);
    if w * h > 1048576 {
        return false;
    }
    let fit = (
        size.0 / f64::from(tree.size().width()),
        size.1 / f64::from(tree.size().height()),
    );
    let mut shapes = Vec::new();
    if collect(tree.root(), fit, size.1, None, &mut shapes, 1., 0).is_none()
        || w * h * shapes.len() > 16 * 1024 * 1024
    {
        return false;
    }
    if let Some((svg, scale)) = glyph
        && let [Draw::Shape(shape)] = shapes.as_mut_slice()
        && let Some(path) = glyph_outline(svg, scale, size.1)
    {
        shape.path = path;
    }
    let glyph = glyph.is_some();
    let partial = glyph || size.0.fract() != 0. || size.1.fract() != 0.;
    if partial
        && shapes
            .iter()
            .any(|s| matches!(s,Draw::Shape(shape) if shape.clip.is_some()))
    {
        return false;
    }
    // Bound the edge-pair sweep before painting into the destination.
    let mut paths = Vec::new();
    for draw in &shapes {
        if let Draw::Shape(shape) = draw {
            let polys = coverage::polygons(&shape.path);
            if polys.iter().map(Vec::len).sum::<usize>() > 512
                || shape.clip.as_ref().is_some_and(|(path, _)| {
                    coverage::polygons(path).iter().map(Vec::len).sum::<usize>() > 512
                })
            {
                return false;
            }
            paths.push(polys);
        }
    }
    let mut paths = paths.into_iter();
    let mut layers: Vec<Vec<u8>> = Vec::new();
    for item in shapes {
        let shape = match item {
            Draw::Shape(s) => s,
            Draw::Begin => {
                layers.push(vec![0; w * h * 4]);
                continue;
            }
            Draw::End(a) => {
                let layer = layers.pop().expect("balanced drawing groups");
                for (p, c) in layers
                    .last_mut()
                    .map_or_else(|| pix.data_mut(), Vec::as_mut_slice)
                    .chunks_exact_mut(4)
                    .zip(layer.as_chunks::<4>().0)
                {
                    blend(p, *c, a)
                }
                continue;
            }
        };

        let polys = paths.next().expect("prepared outline for each shape");
        let (rows, _) = if let Some((clip, rule)) = &shape.clip {
            coverage::coverage_through(
                (clip, *rule, true),
                None,
                (&polys, shape.rule, true),
                w,
                h,
                (&[], false),
            )
        } else if partial {
            coverage::coverage_in(&polys, w, h, shape.rule, size, glyph)
        } else {
            coverage::coverage(&polys, w, h, shape.rule)
        };
        for (row, target) in rows.iter().rev().zip(
            layers
                .last_mut()
                .map_or_else(|| pix.data_mut(), Vec::as_mut_slice)
                .chunks_exact_mut(w * 4),
        ) {
            for (&alpha, p) in row.iter().zip(target.chunks_exact_mut(4)) {
                blend(p, shape.rgba, alpha);
            }
        }
    }
    true
}

// On iOS a presentation attribute overrides the same class property. A fill
// with its own opacity combines it with the opacity of surrounding groups
// before the groups are composited. Keep the original SVG as vector data.
pub(crate) fn presentation(data: &[u8]) -> Option<String> {
    use usvg::roxmltree::Document;
    let text = std::str::from_utf8(data).ok()?;
    if !text.contains("class=") && !text.contains("opacity=") {
        return None;
    }
    let doc = Document::parse(text).ok()?;
    let mut edits = Vec::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        let attr = |name| node.attributes().find(|a| a.name() == name);
        if node.has_attribute("class")
            && !node.has_attribute("style")
            && let Some(fill) = attr("fill")
        {
            let v = fill.value();
            if v.starts_with('#') && v[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
                edits.push((fill.range(), format!("style=\"fill:{v}\"")));
            }
        }
        if !matches!(
            node.tag_name().name(),
            "rect" | "path" | "circle" | "ellipse" | "polygon"
        ) || node.has_attribute("style")
            || node.has_attribute("class")
            || node.has_attribute("stroke")
            || !node.has_attribute("fill")
        {
            continue;
        }
        let Some(opacity) = attr("opacity") else {
            continue;
        };
        let own = opacity.value().parse::<f64>().ok()?;
        if !(0.0..1.0).contains(&own) {
            continue;
        }
        let mut a = own;
        for parent in node.ancestors().skip(1).filter(|n| n.is_element()) {
            if parent.has_attribute("stroke") {
                return None;
            }
            a *= parent
                .attribute("opacity")
                .unwrap_or("1")
                .parse::<f64>()
                .ok()?;
        }
        if let Some(fill) = attr("fill-opacity") {
            a *= fill.value().parse::<f64>().ok()?;
            edits.push((fill.range(), String::new()));
        }
        if !(0.0..=1.0).contains(&a) {
            return None;
        }
        edits.push((opacity.range(), format!("fill-opacity=\"{a}\"")));
    }
    if edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|(r, _)| r.start);
    let mut s = text.to_owned();
    for (r, value) in edits.into_iter().rev() {
        s.replace_range(r, &value)
    }
    Some(s)
}

/// Keep the double-precision transform of a single generated glyph until
/// after it has been scaled into the destination pixel grid.
fn glyph_outline(svg: &str, scale: f64, height: f64) -> Option<Vec<Element>> {
    use kurbo::PathEl;
    let doc = usvg::roxmltree::Document::parse(svg).ok()?;
    let mut paths = doc.descendants().filter(|n| n.has_tag_name("path"));
    let path = paths.next()?;
    let group = path.parent_element()?;
    if paths.next().is_some()
        || !group.has_tag_name("g")
        || group.attribute("id") != Some("s")
        || path.has_attribute("transform")
    {
        return None;
    }
    let matrix = group
        .attribute("transform")?
        .strip_prefix("matrix(")?
        .strip_suffix(')')?;
    let [a, b, c, d, e, f]: [f64; 6] = matrix
        .split_ascii_whitespace()
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?
        .try_into()
        .ok()?;
    let at = |p: kurbo::Point| {
        let x = a * scale * p.x + c * scale * p.y + e * scale;
        let y = height - (b * p.x + d * p.y + f) * scale;
        (x.abs() <= 8192. && y.abs() <= 8192.).then_some(Point { x, y })
    };
    let bez = kurbo::BezPath::from_svg(path.attribute("d")?).ok()?;
    bez.elements()
        .iter()
        .map(|el| {
            Some(match *el {
                PathEl::MoveTo(p) => Element::Move(at(p)?),
                PathEl::LineTo(p) => Element::Line(at(p)?),
                PathEl::QuadTo(a, b) => Element::Quadratic(at(a)?, at(b)?),
                PathEl::CurveTo(a, b, c) => Element::Cubic(at(a)?, at(b)?, at(c)?),
                PathEl::ClosePath => Element::Close,
            })
        })
        .collect()
}
