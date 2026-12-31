//! Single-page path artwork. Re-emit the supported PDF drawing operators in
//! CoreGraphics order. Leave complex pages intact (text, masks, shadings,
//! embedded images, nontrivial page boxes or groups). See rules_applecross
//! docs/clean-room/actool.md, Exact PDFs.
use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, write::ZlibEncoder};
use lopdf::{Dictionary, Document, Object, content::Content};
use std::io::Write;

fn number(n: f64) -> String {
    if n.abs() < 1e-6 {
        return "0".into();
    }
    let digits = (6 - n.abs().log10().floor() as i32).clamp(0, 12) as usize;
    let s = format!("{n:.digits$}");
    if digits > 0 {
        s.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        s
    }
}
fn nums(objects: &[Object]) -> Result<Vec<f64>> {
    objects
        .iter()
        .map(|o| {
            let v = o.as_float()?.to_string().parse::<f64>()?;
            ensure!(v.abs() < 1e8, "PDF coordinate outside supported range");
            Ok(v)
        })
        .collect()
}
fn lines(parts: &[String]) -> String {
    let mut out = String::new();
    let mut column = 0;
    for part in parts {
        if column >= 73 {
            out.push('\n');
            column = 0
        } else if column != 0 {
            out.push(' ');
            column += 1
        }
        out.push_str(part);
        column += part.len();
    }
    out
}
fn op(dst: &mut Vec<String>, args: &[f64], name: &str) {
    if name == "re" {
        dst.push(
            args.iter()
                .copied()
                .map(number)
                .collect::<Vec<_>>()
                .join(" "),
        );
    } else {
        dst.extend(args.iter().copied().map(number));
    }
    dst.push(name.into());
}

#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    offsets: Vec<usize>,
}
impl Writer {
    fn object(&mut self, n: usize, body: &[u8]) -> Result<()> {
        if n >= self.offsets.len() {
            self.offsets.resize(n + 1, 0)
        }
        self.offsets[n] = self.bytes.len();
        writeln!(self.bytes, "{n} 0 obj")?;
        self.bytes.extend(body);
        self.bytes.extend(b"\nendobj\n");
        Ok(())
    }
    fn stream(&mut self, n: usize, attrs: &str, raw: &[u8]) -> Result<()> {
        let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
        z.write_all(raw)?;
        let bytes = z.finish()?;
        let mut body = format!(
            "<< {attrs}/Length {} /Filter /FlateDecode >>\nstream\n",
            bytes.len()
        )
        .into_bytes();
        body.extend(bytes);
        body.extend(b"\nendstream");
        self.object(n, &body)
    }
}

#[derive(Default)]
pub(crate) struct Page {
    commands: Vec<String>,
    profiles: Vec<(usize, Vec<u8>)>,
    alphas: Vec<(String, String)>,
}
fn named<'a>(dict: &'a Dictionary, kind: &[u8], name: &[u8]) -> Result<&'a Object> {
    Ok(dict.get(kind)?.as_dict()?.get(name)?)
}
fn rect(a: &[f64]) -> Result<[f64; 4]> {
    let &[x, y, x2, y2] = a else {
        bail!("invalid rectangle")
    };
    ensure!(x2 > x && y2 > y, "empty rectangle");
    Ok([x, y, x2 - x, y2 - y])
}
fn profile(page: &mut Page, doc: &Document, res: &Dictionary, name: &[u8]) -> Result<usize> {
    let pair = named(res, b"ColorSpace", name)?.as_array()?;
    ensure!(
        pair.len() == 2 && pair[0].as_name()? == b"ICCBased",
        "non ICC color"
    );
    let stream = doc.get_object(pair[1].as_reference()?)?.as_stream()?;
    let channels = stream.dict.get(b"N")?.as_i64()?;
    ensure!(
        matches!(channels, 1 | 3) && !stream.dict.has(b"Range"),
        "unsupported profile"
    );
    let data = stream.get_plain_content()?;
    ensure!(data.len() <= 16 * 1024 * 1024, "profile too large");
    if let Some(i) = page.profiles.iter().position(|(_, d)| *d == data) {
        return Ok(i + 1);
    }
    page.profiles.push((channels as usize, data));
    Ok(page.profiles.len())
}

impl Page {
    fn draw(&mut self, doc: &Document, res: &Dictionary, bytes: &[u8], depth: usize) -> Result<()> {
        ensure!(
            depth <= 16 && bytes.len() <= 4 * 1024 * 1024,
            "complex drawing"
        );
        let content = Content::decode(bytes)?;
        let mut stack = 0;
        let mut restored = false;
        let mut emitted_alpha = [None, None];
        let mut path: Vec<String> = Vec::new();
        let mut style = Vec::new();
        let mut colors = [None, None];
        let mut active = [None, None];
        let mut pending_color: [Option<Vec<f64>>; 2] = [None, None];
        let mut state = None;
        let mut clip = false;
        let mut matrix = [1., 0., 0., 1., 0., 0.];
        let mut transformed = false;
        let mut current = [0.; 2];
        let mut last_move = false;
        let mut compound = false;
        let mut has_drawn = false;
        for operation in content.operations {
            let args = &operation.operands;
            let tag = operation.operator.as_str();
            let [a, b, c, d, e, f] = matrix;
            let point = |x: f64, y: f64| [a * x + c * y + e, b * x + d * y + f];
            ensure!(
                !restored || tag == "q",
                "drawing after restoring complex state"
            );
            match tag {
                "q" => {
                    ensure!(
                        stack == 0
                            && path.is_empty()
                            && style.is_empty()
                            && pending_color == [None, None],
                        "nested state"
                    );
                    restored = false;
                    stack += 1;
                    if has_drawn {
                        ensure!(!clip, "nested clip");
                        self.commands.extend(["Q".into(), "q".into()]);
                        active = [None, None];
                        emitted_alpha = [None, None];
                    }
                    has_drawn = false;
                }
                "Q" => {
                    ensure!(stack == 1 && path.is_empty(), "unbalanced state");
                    stack -= 1;
                    restored = true;
                    matrix = [1., 0., 0., 1., 0., 0.];
                    transformed = false;
                    colors = [None, None];
                    pending_color = [None, None];
                    state = None;
                    style.clear();
                    clip = false;
                }
                "cm" => {
                    ensure!(!transformed && path.is_empty(), "compound transform");
                    matrix = nums(args)?
                        .try_into()
                        .map_err(|_| anyhow::anyhow!("invalid matrix"))?;
                    transformed = true;
                }
                "gs" => {
                    let key = args.first().context("missing state")?.as_name()?;
                    let dict = named(res, b"ExtGState", key)?.as_dict()?;
                    ensure!(
                        dict.iter()
                            .all(|(k, _)| matches!(k.as_slice(), b"ca" | b"CA" | b"Type")),
                        "unsupported graphics state"
                    );
                    state = Some(dict);
                }
                "cs" | "CS" => {
                    let i = usize::from(tag == "CS");
                    colors[i] = Some(profile(
                        self,
                        doc,
                        res,
                        args.first().context("missing color")?.as_name()?,
                    )?);
                }
                "sc" | "SC" => {
                    let i = usize::from(tag == "SC");
                    let index = colors[i].context("missing color space")?;
                    ensure!(
                        args.len() == self.profiles[index - 1].0,
                        "invalid component count"
                    );
                    pending_color[i] = Some(nums(args)?);
                }
                "g" if nums(args)? == [0.] && !has_drawn && colors[0].is_none() => {}
                "w" | "J" | "j" | "M" => {
                    ensure!(args.len() == 1, "invalid stroke parameter");
                    style.push((tag.to_owned(), nums(args)?));
                }
                "re" => {
                    let v = nums(args)?;
                    let &[x, y, w, h] = v.as_slice() else {
                        bail!("bad rect")
                    };
                    if last_move {
                        path.truncate(path.len() - 3);
                        compound = true;
                    }
                    if path.len() == 2 && path[1] == "re" {
                        let v = path[0]
                            .split_whitespace()
                            .map(str::parse::<f64>)
                            .collect::<Result<Vec<_>, _>>()?;
                        let &[px, py, pw, ph] = v.as_slice() else {
                            bail!("invalid compound rectangle")
                        };
                        path.clear();
                        for (p, t) in [
                            ([px, py], "m"),
                            ([px + pw, py], "l"),
                            ([px + pw, py + ph], "l"),
                            ([px, py + ph], "l"),
                        ] {
                            op(&mut path, &p, t)
                        }
                        path.push("h".into());
                    }
                    if transformed && (b != 0. || c != 0.) {
                        ensure!(!has_drawn && !clip && path.is_empty(), "rotated path");
                        for (p, t) in [
                            ([x, y], "m"),
                            ([x + w, y], "l"),
                            ([x + w, y + h], "l"),
                            ([x, y + h], "l"),
                        ] {
                            op(&mut path, &p, t)
                        }
                        path.push("h".into());
                    } else if d < 0. || a < 0. || last_move || !path.is_empty() {
                        for (p, t) in [
                            (point(x, y), "m"),
                            (point(x + w, y), "l"),
                            (point(x + w, y + h), "l"),
                            (point(x, y + h), "l"),
                        ] {
                            op(&mut path, &p, t)
                        }
                        path.push("h".into());
                    } else {
                        op(&mut path, &[a * x + e, d * y + f, a * w, d * h], "re")
                    }
                    last_move = false;
                    current = point(x, y);
                }
                "m" | "l" | "c" | "v" | "y" => {
                    ensure!(b == 0. && c == 0., "rotated path");
                    let values = nums(args)?;
                    ensure!(
                        values.len()
                            == match tag {
                                "c" => 6,
                                "v" | "y" => 4,
                                _ => 2,
                            },
                        "invalid path"
                    );
                    if tag == "m" && last_move {
                        path.truncate(path.len() - 3)
                    }
                    let mut coords = Vec::new();
                    if tag == "v" {
                        coords.extend(current)
                    }
                    for pair in values.chunks_exact(2) {
                        current = point(pair[0], pair[1]);
                        coords.extend(current)
                    }
                    if tag == "y" {
                        coords.extend(current)
                    }
                    op(
                        &mut path,
                        &coords,
                        if matches!(tag, "v" | "y") { "c" } else { tag },
                    );
                    last_move = tag == "m";
                }
                "h" => {
                    path.push(tag.into());
                    last_move = false;
                }
                "W" | "W*" => {
                    path.push(tag.into());
                    clip = true;
                }
                "Do" => {
                    ensure!(
                        args.len() == 1
                            && !transformed
                            && !has_drawn
                            && path.is_empty()
                            && state.is_none()
                            && style.is_empty()
                            && colors == [None, None],
                        "complex external object"
                    );
                    let obj = named(res, b"XObject", args[0].as_name()?)?;
                    let form = doc.get_object(obj.as_reference()?)?.as_stream()?;
                    ensure!(
                        form.dict.get(b"Subtype")?.as_name()? == b"Form"
                            && !form.dict.has(b"Matrix")
                            && !form.dict.has(b"Group"),
                        "complex form"
                    );
                    let bounds = rect(&nums(form.dict.get(b"BBox")?.as_array()?)?)?;
                    let mut clip_command = Vec::new();
                    op(&mut clip_command, &bounds, "re");
                    clip_command.extend(["W".into(), "n".into()]);
                    if !self.commands.ends_with(&clip_command) {
                        self.commands.extend(clip_command)
                    }
                    self.draw(
                        doc,
                        form.dict.get(b"Resources")?.as_dict()?,
                        &form.get_plain_content()?,
                        depth + 1,
                    )?;
                    has_drawn = true;
                    clip = true;
                }
                "S" | "f" | "f*" | "B" | "B*" | "n" => {
                    if last_move {
                        path.truncate(path.len() - 3);
                        last_move = false
                    }
                    // A single, closed, axis-aligned rectangle can use re.
                    // Preserve winding on compound paths, reflections and strokes.
                    if !compound
                        && matches!(tag, "f" | "f*" | "n")
                        && a > 0.
                        && d > 0.
                        && b == 0.
                        && c == 0.
                        && path.len() == 13 + usize::from(tag == "n")
                        && path[2] == "m"
                        && path[5] == "l"
                        && path[8] == "l"
                        && path[11] == "l"
                        && path[12] == "h"
                        && ((path[1] == path[4]
                            && path[3] == path[6]
                            && path[7] == path[10]
                            && path[0] == path[9])
                            || (path[0] == path[3]
                                && path[4] == path[7]
                                && path[6] == path[9]
                                && path[10] == path[1]))
                    {
                        let [x, y, x1, y1] = [
                            path[0].parse::<f64>()?,
                            path[1].parse::<f64>()?,
                            path[6].parse::<f64>()?,
                            path[7].parse::<f64>()?,
                        ];
                        let cmd = path.get(13).cloned();
                        path.clear();
                        op(
                            &mut path,
                            &[x.min(x1), y.min(y1), (x - x1).abs(), (y - y1).abs()],
                            "re",
                        );
                        path.extend(cmd);
                    }
                    ensure!(!path.is_empty(), "empty PDF path");
                    let stroke = matches!(tag, "S" | "B" | "B*");
                    if stroke {
                        style.sort_by_key(|(k, _)| match k.as_str() {
                            "w" => 0,
                            "J" => 1,
                            "j" => 2,
                            _ => 3,
                        });
                        for (k, v) in style.drain(..) {
                            op(&mut self.commands, &v, &k)
                        }
                    }
                    if tag != "n" {
                        for i in 0..2 {
                            if (i == 1 && !stroke) || (i == 0 && tag == "S") {
                                continue;
                            }
                            if let Some(v) = pending_color[i].take() {
                                let id = colors[i].context("no color space")?;
                                if active[i] != Some(id) {
                                    self.commands.extend([
                                        format!("/Cs{id}"),
                                        if i == 0 { "cs".into() } else { "CS".into() },
                                    ]);
                                    active[i] = Some(id)
                                }
                                op(&mut self.commands, &v, if i == 0 { "sc" } else { "SC" });
                            }
                        }
                        if let Some(dict) = state {
                            ensure!(!tag.starts_with('B'), "compound transparency");
                            let key = if stroke { "CA" } else { "ca" };
                            if let Ok(alpha) = dict.get(key.as_bytes()) {
                                let value = alpha.as_float()?;
                                ensure!((0.0..=1.0).contains(&value), "bad alpha");
                                let item = (key.to_string(), value.to_string());
                                if !self.alphas.contains(&item) {
                                    self.alphas.push(item.clone())
                                }
                                let n = self.alphas.iter().position(|p| p == &item).unwrap() + 1;
                                if emitted_alpha[usize::from(stroke)] != Some(n) {
                                    self.commands.extend([format!("/Gs{n}"), "gs".into()]);
                                    emitted_alpha[usize::from(stroke)] = Some(n);
                                }
                            }
                        }
                    }
                    let rotate = transformed && (b != 0. || c != 0.);
                    if rotate {
                        self.commands.push("q".into());
                        op(&mut self.commands, &matrix, "cm")
                    } else if stroke && transformed {
                        ensure!(a.abs() == 1. && d.abs() == 1., "scaled stroke")
                    }
                    self.commands.append(&mut path);
                    compound = false;
                    self.commands.push(tag.into());
                    if rotate {
                        self.commands.push("Q".into())
                    }
                    has_drawn = true;
                }
                _ => bail!("unsupported PDF operator {tag}"),
            }
        }
        ensure!(stack == 0 && path.is_empty(), "unfinished PDF path");
        Ok(())
    }
}

fn metadata(doc: &Document) -> Result<(String, [String; 2])> {
    let mut info = vec!["<<".to_owned()];
    let mut ids = ["0".repeat(32), "0".repeat(32)];
    if let Ok(item) = doc.trailer.get(b"Info") {
        let dict = doc.dereference(item)?.1.as_dict()?;
        if let Ok(p) = dict.get(b"Producer") {
            let text = std::str::from_utf8(p.as_str()?)?;
            ensure!(
                text.bytes().all(|c| (32..127).contains(&c)),
                "non ASCII producer"
            );
            info.extend([
                "/Producer".into(),
                format!(
                    "({})",
                    text.replace('\\', "\\\\")
                        .replace('(', "\\(")
                        .replace(')', "\\)")
                ),
            ]);
        }
        if let Ok(d) = dict.get(b"CreationDate") {
            let date = std::str::from_utf8(d.as_str()?)?
                .strip_prefix("D:")
                .context("date prefix")?;
            ensure!(date.is_ascii() && date.len() >= 14, "invalid date");
            let (stamp, zone) = date.split_at(14);
            let date = time::Date::from_calendar_date(
                stamp[..4].parse()?,
                time::Month::try_from(stamp[4..6].parse::<u8>()?)?,
                stamp[6..8].parse()?,
            )?
            .with_hms(
                stamp[8..10].parse()?,
                stamp[10..12].parse()?,
                stamp[12..14].parse()?,
            )?;
            let offset = if zone.starts_with('Z') || !zone.ends_with(char::from(39)) {
                0
            } else {
                ensure!(
                    zone.len() >= 6
                        && zone.as_bytes()[3] == 39
                        && matches!(zone.as_bytes()[0], b'+' | b'-'),
                    "bad zone"
                );
                (if zone.starts_with('-') { -1 } else { 1 })
                    * (zone[1..3].parse::<i64>()? * 60 + zone[4..6].parse::<i64>()?)
            };
            let utc = date
                .checked_sub(time::Duration::minutes(offset))
                .context("bad date")?;
            let stamp = format!(
                "(D:{:04}{:02}{:02}{:02}{:02}{:02}Z00'00')",
                utc.year(),
                utc.month() as u8,
                utc.day(),
                utc.hour(),
                utc.minute(),
                utc.second()
            );
            info.extend([
                "/CreationDate".into(),
                stamp.clone(),
                "/ModDate".into(),
                stamp,
            ]);
        }
        if let Ok(pair) = doc.trailer.get(b"ID").and_then(Object::as_array) {
            for (dest, src) in ids.iter_mut().zip(pair) {
                let raw = src.as_str()?;
                if raw.len() == 16 {
                    *dest = raw.iter().map(|b| format!("{b:02x}")).collect()
                }
            }
        }
    }
    info.push(">>".into());
    Ok((lines(&info), ids))
}

pub(crate) fn rewrite(raw: &[u8]) -> Result<(Vec<u8>, Page)> {
    let doc = Document::load_mem(raw)?;
    let id = doc.get_pages().get(&1).copied().context("missing page")?;
    let page = doc.get_object(id)?.as_dict()?;
    ensure!(
        doc.get_pages().len() == 1
            && !doc.is_encrypted()
            && !page.has(b"Group")
            && !page.has(b"Rotate")
            && !page.has(b"CropBox")
            && !page.has(b"UserUnit")
            && !page.has(b"Annots"),
        "complex page"
    );
    let [x, y, width, height] = rect(&nums(page.get(b"MediaBox")?.as_array()?)?)?;
    ensure!(x == 0. && y == 0., "nonzero origin");
    let resources = page.get(b"Resources")?.as_dict()?;
    let mut art = Page::default();
    art.commands.extend(["q".into(), "Q".into(), "q".into()]);
    art.draw(&doc, resources, &doc.get_page_content(id)?, 0)?;
    art.commands.push("Q".into());
    let mut writer = Writer {
        bytes: b"%PDF-1.3\n%\xc4\xe5\xf2\xe5\xeb\xa7\xf3\xa0\xd0\xc4\xc6\n".to_vec(),
        ..Default::default()
    };
    writer.stream(4, "", lines(&art.commands).as_bytes())?;
    writer.object(
        1,
        b"<< /Type /Page /Parent 2 0 R /Resources 3 0 R /Contents 4 0 R >>",
    )?;
    let mut resources = vec!["<< /ProcSet [ /PDF ]".to_owned()];
    let first_state = 5 + art.profiles.len();
    for (label, prefix, first, count) in [
        ("ColorSpace", "Cs", 5, art.profiles.len()),
        ("ExtGState", "Gs", first_state, art.alphas.len()),
    ] {
        if count == 0 {
            continue;
        }
        resources.extend([format!("/{label}"), "<<".into()]);
        for i in 0..count {
            resources.extend([format!("/{prefix}{}", i + 1), format!("{} 0 R", first + i)])
        }
        resources.push(">>".into())
    }
    resources.push(">>".into());
    writer.object(3, lines(&resources).as_bytes())?;
    for (i, (key, value)) in art.alphas.iter().enumerate() {
        writer.object(
            first_state + i,
            format!("<< /Type /ExtGState /{key} {value} >>").as_bytes(),
        )?
    }
    let first_profile = first_state + art.alphas.len();
    for (i, (channels, data)) in art.profiles.iter().enumerate() {
        let n = first_profile + i;
        let space = if *channels == 1 { "Gray" } else { "RGB" };
        writer.stream(
            n,
            &format!("/N {channels} /Alternate /Device{space} "),
            data,
        )?;
        writer.object(5 + i, format!("[ /ICCBased {n} 0 R ]").as_bytes())?;
    }
    let catalog = first_profile + art.profiles.len();
    let pages = format!(
        "<< /Type /Pages /MediaBox [0 0 {} {}] /Count 1 /Kids [ 1 0 R ] >>",
        number(width),
        number(height)
    );
    writer.object(2, pages.as_bytes())?;
    writer.object(catalog, b"<< /Type /Catalog /Pages 2 0 R >>")?;
    let (info, [id1, id2]) = metadata(&doc)?;
    writer.object(catalog + 1, info.as_bytes())?;
    let size = writer.offsets.len();
    let xref = writer.bytes.len();
    writeln!(writer.bytes, "xref\n0 {size}\n0000000000 65535 f ")?;
    for o in &writer.offsets[1..] {
        writeln!(writer.bytes, "{o:010} 00000 n ")?;
    }
    writeln!(
        writer.bytes,
        "trailer\n<< /Size {size} /Root {catalog} 0 R /Info {} 0 R /ID [ <{id1}>\n<{id2}> ] >>\nstartxref\n{xref}\n%%EOF",
        catalog + 1
    )?;
    Ok((writer.bytes, art))
}
use super::coverage::{self, Element as El, Point, Rule};
use super::stroke::{self, Cap, Join, Style};
use super::wide;
type Color = [f32; 3];

#[derive(Clone)]
struct State {
    matrix: [f64; 6],
    width: f64,
    style: Style,
    alpha: [f32; 2],
    spaces: [usize; 2],
    colors: [Color; 2],
    clip: Option<(Vec<El>, Rule, bool)>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            matrix: [1., 0., 0., 1., 0., 0.],
            width: 1.,
            style: Style {
                join: Join::Miter,
                cap: Cap::Butt,
                miter_limit: 10.,
            },
            alpha: [1., 1.],
            spaces: [0, 0],
            colors: [[0.; 3]; 2],
            clip: None,
        }
    }
}
fn transform(path: &[El], m: [f64; 6], scale: f64) -> Option<Vec<El>> {
    let [a, b, c, d, e, f] = m;
    let at = |Point { x, y }: Point| {
        let (x, y) = ((a * x + c * y + e) * scale, (b * x + d * y + f) * scale);
        (x.abs() <= 8192. && y.abs() <= 8192.).then_some(Point { x, y })
    };
    path.iter()
        .map(|el| {
            Some(match *el {
                El::Move(p) => El::Move(at(p)?),
                El::Line(p) => El::Line(at(p)?),
                El::Close => El::Close,
                El::Cubic(p, q, r) => El::Cubic(at(p)?, at(q)?, at(r)?),
                El::Quadratic(p, q) => El::Quadratic(at(p)?, at(q)?),
            })
        })
        .collect()
}
struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    p3: Option<Vec<[u16; 4]>>,
    profiles: Vec<moxcms::ColorProfile>,
    draws: usize,
}

fn convert(p: &moxcms::ColorProfile, c: Color) -> Option<Color> {
    if p.color_space == moxcms::DataColorSpace::Gray {
        return (c[0] == 0. || c[0] == 1.).then_some(c);
    }
    let xyz = [p.red_colorant, p.green_colorant, p.blue_colorant]
        .map(|v| [v.x, v.y, v.z].map(|x| (x * 65536.).round() as i32));
    if xyz
        == [
            [28578, 14581, 912],
            [25241, 46981, 6362],
            [9376, 3972, 46799],
        ]
    {
        return Some(c);
    }
    if c == [1.; 3] {
        let under = 1. - f32::EPSILON / 2.;
        if wide::display_p3(p) {
            return Some([under, 1., 1.]);
        }
        if xyz[0] == [0x744d, 0x3dee, 0x03d0] {
            return Some([1., under, 1.]);
        }
        return Some(c);
    }
    let curve = if wide::standard_p3(p) {
        Some(wide::Curve::Srgb)
    } else if p.red_trc == p.green_trc && p.green_trc == p.blue_trc {
        match p.red_trc.as_ref() {
            Some(moxcms::ToneReprCurve::Lut(t)) if t.as_slice() == [461] => {
                Some(wide::Curve::Gamma18)
            }
            Some(moxcms::ToneReprCurve::Lut(t)) if t.as_slice() == [563] => {
                Some(wide::Curve::Gamma22)
            }
            _ => None,
        }
    } else {
        None
    };
    if let Some(curve) = curve {
        let matrix = wide::to_srgb_from(&xyz);
        let rgb = wide::convert(curve, &matrix, c);
        if rgb.iter().all(|v| v.is_finite()) {
            return Some(rgb.map(|v| v.clamp(0., 1.)));
        }
    }
    let tr = p
        .create_transform_f32(
            moxcms::Layout::Rgb,
            &moxcms::ColorProfile::new_srgb(),
            moxcms::Layout::Rgb,
            Default::default(),
        )
        .ok()?;
    let mut rgb = [0.; 3];
    tr.transform(&c, &mut rgb).ok()?;
    Some(rgb.map(|x| x.clamp(0., 1.)))
}

impl Canvas {
    fn paint(
        &mut self,
        path: &[El],
        state: &State,
        scale: f64,
        stroke: bool,
        rule: Rule,
    ) -> Option<()> {
        let (w, h) = (self.width, self.height);
        self.draws += 1;
        if self.draws * w * h > 16777216 || path.len() > 512 {
            return None;
        }
        let outline;
        let path = if stroke {
            if state.width <= 0. || state.width > 1024. {
                return None;
            }
            outline = stroke::stroke(path, state.width, &state.style, true).0;
            &outline[..]
        } else {
            path
        };
        let path = transform(path, state.matrix, scale)?;
        let polys = coverage::polygons(&path);
        if polys.iter().map(Vec::len).sum::<usize>() > 512 {
            return None;
        }
        let (rows, _) = if let Some((clip, clip_rule, rect)) = &state.clip {
            coverage::coverage_through(
                (clip, *clip_rule, *rect),
                None,
                (&polys, rule, !stroke),
                w,
                h,
                (&[], false),
            )
        } else if stroke {
            coverage::coverage_of_other(&polys, w, h, rule)
        } else {
            coverage::coverage(&polys, w, h, rule)
        };
        let index = usize::from(stroke);
        let color = state.colors[index];
        let alpha = state.alpha[index];
        let srgb = if let Some(id) = state.spaces[index].checked_sub(1) {
            convert(self.profiles.get(id)?, color)?
        } else {
            color
        };
        let rgb = [srgb[0], srgb[1], srgb[2], 1.].map(|c| (c * (alpha * 255.)).round() as u8);
        let deep =
            [color[0], color[1], color[2], 1.].map(|c| (c * (alpha * 65535.) + 0.5).floor() as u32);
        for (i, &sample) in rows.iter().rev().flatten().enumerate() {
            if sample == 0 {
                continue;
            }
            super::drawing::blend(&mut self.pixels[i * 4..i * 4 + 4], rgb, sample);
            if let Some(buf) = &mut self.p3 {
                let src = deep.map(|v| (v * u32::from(sample) + 127) / 255);
                for (dst, v) in buf[i].iter_mut().zip(src) {
                    *dst = (v + (u32::from(*dst) * (65535 - src[3]) + 32767) / 65535).min(65535)
                        as u16;
                }
            }
        }
        Some(())
    }
}
pub(crate) struct Raster {
    pub pixels: Vec<u8>,
    pub wide: Option<wide::Extended>,
}

impl Page {
    pub(crate) fn render(&self, w: u32, h: u32, scale: f64) -> Option<Raster> {
        let n = w as usize * h as usize;
        if n > 1048576 || self.commands.len() > 32768 {
            return None;
        }
        let profiles = self
            .profiles
            .iter()
            .map(|(_, data)| moxcms::ColorProfile::new_from_slice(data).ok())
            .collect::<Option<Vec<_>>>()?;
        let deep = !profiles.is_empty() && profiles.iter().all(wide::standard_p3);
        let mut canvas = Canvas {
            width: w as usize,
            height: h as usize,
            pixels: vec![0; n * 4],
            p3: deep.then(|| vec![[0; 4]; n]),
            profiles,
            draws: 0,
        };
        let mut state = State::default();
        let mut stack = Vec::new();
        let mut path = Vec::new();
        let mut args = Vec::new();
        let mut id = 0;
        let mut clipping = None;
        let mut rectangle = false;
        // Replay the normalized page operators used by the PDF writer.
        for op in self
            .commands
            .iter()
            .flat_map(|group| group.split_ascii_whitespace())
        {
            if let Ok(value) = op.parse::<f64>() {
                args.push(value);
                continue;
            }
            if let Some(name) = op.strip_prefix("/Cs").or_else(|| op.strip_prefix("/Gs")) {
                id = name.parse::<usize>().ok()?;
                continue;
            }
            match (op, args.as_slice()) {
                ("q", []) => stack.push(state.clone()),
                ("Q", []) => state = stack.pop()?,
                ("m", [x, y]) => path.push(El::Move(Point { x: *x, y: *y })),
                ("l", [x, y]) => path.push(El::Line(Point { x: *x, y: *y })),
                ("c", &[x, y, u, v, a, b]) => path.push(El::Cubic(
                    Point { x, y },
                    Point { x: u, y: v },
                    Point { x: a, y: b },
                )),
                ("h", []) => path.push(El::Close),
                ("re", &[x, y, w, h]) => {
                    rectangle = path.is_empty();
                    path.extend([
                        El::Move(Point { x, y }),
                        El::Line(Point { x: x + w, y }),
                        El::Line(Point { x: x + w, y: y + h }),
                        El::Line(Point { x, y: y + h }),
                        El::Close,
                    ])
                }
                ("W" | "W*", []) => {
                    clipping = Some(if op == "W" {
                        Rule::NonZero
                    } else {
                        Rule::EvenOdd
                    })
                }
                ("n", []) => {
                    if let Some(rule) = clipping.take() {
                        if state.clip.is_some() {
                            return None;
                        }
                        let clip = transform(&path, state.matrix, scale)?;
                        if coverage::polygons(&clip)
                            .iter()
                            .map(Vec::len)
                            .sum::<usize>()
                            > 512
                        {
                            return None;
                        }
                        state.clip = Some((clip, rule, rectangle));
                    }
                    path.clear();
                    rectangle = false;
                }
                ("cm", values) => state.matrix = values.try_into().ok()?,
                ("w", &[v]) => state.width = v,
                ("J", &[v]) => {
                    state.style.cap = *([Cap::Butt, Cap::Round, Cap::Square].get(v as usize)?)
                }
                ("j", &[v]) => {
                    state.style.join = *([Join::Miter, Join::Round, Join::Bevel].get(v as usize)?)
                }
                ("M", &[v]) => state.style.miter_limit = v,
                ("cs" | "CS", []) => state.spaces[usize::from(op == "CS")] = id,
                ("sc" | "SC", v) => {
                    state.colors[usize::from(op == "SC")] = match v {
                        [a] => [*a as f32; 3],
                        [r, g, b] => [*r as f32, *g as f32, *b as f32],
                        _ => return None,
                    }
                }
                ("gs", []) => {
                    let (k, v) = self.alphas.get(id.checked_sub(1)?)?;
                    state.alpha[usize::from(k == "CA")] = v.parse().ok()?;
                }
                ("S" | "f" | "B" | "f*" | "B*", []) => {
                    if !matches!(op, "S") {
                        canvas.paint(
                            &path,
                            &state,
                            scale,
                            false,
                            if op.ends_with('*') {
                                Rule::EvenOdd
                            } else {
                                Rule::NonZero
                            },
                        )?
                    }
                    if matches!(op, "S" | "B" | "B*") {
                        canvas.paint(&path, &state, scale, true, Rule::NonZero)?
                    }
                    path.clear();
                }
                _ => return None,
            }
            args.clear()
        }
        let wide = canvas
            .p3
            .and_then(|buf| wide::render_p3(&buf, w, &mut canvas.pixels));
        Some(Raster {
            pixels: canvas.pixels,
            wide,
        })
    }
}
