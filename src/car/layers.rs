//! Layer references in the CSI metadata of Icon Composer groups and stacks.
use super::{COLOR, Catalog, IMAGE, Source, Traits, raw_payload, set_length, words};
use anyhow::{Context, Result, bail, ensure};
use resvg::tiny_skia::Pixmap;
use serde_json::{Value, json};

const GROUP: u16 = 246;
const STACK: u16 = 245;
const GRADIENT: u16 = 247;
#[derive(Default)]
pub struct Link {
    appearance: u16,
    gamut: u16,
    scale: u16,
    device: u16,
    direction: u16,
    frame: [u32; 4],
    id: u16,
    part: u16,
    blend: u32,
    opacity: f32,
    lighting: u32,
    pub(crate) blur: f32,
    pub(crate) specular: u32,
    pub(crate) placement: u32,
    pub(crate) translucency: f32,
    shadow: u32,
    strength: f32,
    pub(crate) refraction: f32,
    pub(crate) depth: f32,
}

fn number(value: &Value, default: f32) -> Result<f32> {
    if value.is_null() {
        return Ok(default);
    }
    let n = value.as_f64().context("Expected numeric icon effect")? as f32;
    ensure!(n.is_finite(), "Invalid icon effect");
    Ok(n)
}

impl Catalog {
    fn link(&self, name: &str, s: &Value) -> Result<Link> {
        let (_, id, part) = self.assets.get(name).context("Missing icon component")?;
        let blend = match s["blend-mode"].as_str().unwrap_or("normal") {
            "normal" => 0,
            "multiply" => 1,
            "screen" => 2,
            "overlay" => 3,
            "darken" => 4,
            "lighten" => 5,
            "color-dodge" => 6,
            "color-burn" => 7,
            "soft-light" => 8,
            "hard-light" => 9,
            "plus-darker" => 26,
            "plus-lighter" => 27,
            x => bail!("Unknown blend mode {x}"),
        };
        let shadow = &s["shadow"];
        let trans = &s["translucency"];
        let refr = &s["refractivity"];
        let placement = match s["specular"].as_str() {
            Some("inside") => 1,
            Some("outside") => 2,
            _ => 0,
        };
        Ok(Link {
            appearance: 0,
            gamut: 0,
            scale: 0,
            device: 0,
            direction: 0,
            frame: [0; 4],
            id: *id,
            part: *part,
            blend,
            opacity: number(&s["opacity"], 1.)?,
            lighting: u32::from(*part == IMAGE && s["glass"] != false)
                | (u32::from(*part == GROUP && s["lighting"] != "combined") << 1),
            blur: number(&s["blur-material"], 0.)?,
            specular: u32::from(*part == GROUP && s["specular"] != false),
            placement,
            translucency: if trans["enabled"] == false {
                0.
            } else {
                number(&trans["value"], if *part == GROUP { 0.5 } else { 0. })?
            },
            shadow: match shadow["kind"].as_str() {
                Some("automatic") => 1,
                Some("layer-color") => 2,
                Some("neutral") => 3,
                _ => 0,
            },
            strength: number(&shadow["opacity"], 0.)?,
            refraction: if refr["enabled"] == true {
                number(&refr["strength"], 0.)?
            } else {
                0.
            },
            depth: if refr["enabled"] == true {
                number(&refr["depth"], 0.)?
            } else {
                0.
            },
        })
    }

    pub fn layer(
        &mut self,
        name: &str,
        pixels: Pixmap,
        svg: Option<(&[u8], u32)>,
        frame: [u32; 4],
        settings: &Value,
    ) -> Result<Link> {
        let t = Traits {
            scale: 1,
            ..Default::default()
        };
        let src = Source {
            file: if svg.is_some() {
                "image.svg"
            } else {
                "image.png"
            },
            width: pixels.width(),
            height: pixels.height(),
            orientation: 1,
        };
        let data = if let Some((svg, space)) = svg {
            src.preserved(svg, t, Some((b" GVS", space)))?
        } else {
            src.bitmap(
                &pixels.take_demultiplied(),
                t,
                false,
                &mut self.encoder,
                None,
            )?
        };
        self.add(name, t, IMAGE, data);
        let mut link = self.link(name, settings)?;
        link.frame = frame;
        Ok(link)
    }
    pub fn background(
        &mut self,
        name: &str,
        colors: [[f32; 4]; 2],
        axis: [f32; 4],
        automatic: bool,
        gray: bool,
    ) -> Result<Link> {
        let t = Traits {
            scale: 1,
            ..Default::default()
        };
        let solid = !automatic && colors[0] == colors[1];
        let mut stops = Vec::new();
        let colors = if automatic { &colors[1..] } else { &colors[..] };
        for (i, &[r, g, b, a]) in colors.iter().enumerate() {
            let color_name = if solid {
                name.to_owned()
            } else {
                format!("{name}-{i}")
            };
            let color = if gray {
                json!({"color-space":"gray-gamma-22","components":{"white":r,"alpha":a}})
            } else {
                json!({"color-space":"srgb","components":{"red":r,"green":g,"blue":b,"alpha":a}})
            };
            self.add(
                &color_name,
                t,
                COLOR,
                super::color(&color_name, t, &color, false)?,
            );
            if solid {
                return self.link(name, &Value::Null);
            }
            words(
                &mut stops,
                &[(i as f32).to_bits(), (color_name.len() + 1).try_into()?],
            );
            stops.extend(color_name.as_bytes());
            stops.push(0);
        }
        let mut data = Source {
            file: name,
            width: 0,
            height: 0,
            orientation: 1,
        }
        .header(0, 0, &[0; 4], 0, 1021, None);
        let start = data.len();
        data.extend(b"ARGG");
        words(&mut data, &[colors.len() as u32, u32::from(!automatic), 0]);
        words(&mut data, &axis.map(f32::to_bits));
        data.extend(stops);
        set_length(&mut data, 180, start)?;
        self.add(name, t, GRADIENT, data);
        self.link(name, &Value::Null)
    }

    pub fn layers(
        &mut self,
        name: &str,
        appearance: u16,
        group: Option<&Value>,
        children: &[Link],
    ) -> Result<Link> {
        let stack = group.is_none();
        let size = if stack { 1024 } else { 0 };
        let file = if stack {
            format!("{name}.iconstack")
        } else {
            "IconGroup".to_owned()
        };
        let mut data = Source {
            file: &file,
            width: size,
            height: size,
            orientation: 1,
        }
        .header(0, 100, b"ATAD", 0, if stack { 1019 } else { 1020 }, None);
        let tail = data.split_off(184);
        write_links(&mut data, children, true)?;
        data.extend(&tail[..16]);
        if stack {
            words(&mut data, &[1005, 28, 20, 0]);
            data.extend(b"public.layeredimage\0");
        }
        data.extend(&tail[16..]);
        set_length(&mut data, 168, 184)?;
        raw_payload(&mut data, &[], super::Storage::Raw)?;
        self.add(
            name,
            Traits {
                appearance,
                scale: 1,
                ..Default::default()
            },
            if stack { STACK } else { GROUP },
            data,
        );
        self.link(name, group.unwrap_or(&Value::Null))
    }
}
pub(super) fn write_links(data: &mut Vec<u8>, children: &[Link], depth: bool) -> Result<()> {
    let tags = [1012, 1020, 1021, 1022];
    for &tag in &tags[..if depth { 4 } else { 3 }] {
        let start = data.len();
        words(data, &[tag, 0, children.len().try_into()?, 0]);
        for l in children {
            match tag {
                1012 => {
                    let [x, y, w, h] = l.frame;
                    words(
                        data,
                        &[
                            0,
                            x,
                            y,
                            w,
                            h,
                            l.blend,
                            l.opacity.to_bits(),
                            16 + 4 * u32::from(l.scale != 0)
                                + 4 * u32::from(l.device != 0)
                                + 4 * u32::from(l.direction != 0)
                                + 4 * u32::from(l.appearance != 0)
                                + 4 * u32::from(l.gamut != 0),
                        ],
                    );
                    for (attr, value) in [
                        (1u16, 85),
                        (2, l.part),
                        (4, l.direction),
                        (12, l.scale),
                        (15, l.device),
                        (17, l.id),
                        (24, l.gamut),
                        (7, l.appearance),
                    ] {
                        if value != 0 {
                            data.extend(attr.to_le_bytes());
                            data.extend(value.to_le_bytes());
                        }
                    }
                    words(data, &[0]);
                }
                1020 => {
                    words(data, &[l.lighting, l.blur.to_bits(), 1]);
                    data.push(0);
                }
                1021 => words(
                    data,
                    &[
                        l.specular,
                        l.translucency.to_bits(),
                        l.shadow,
                        l.strength.to_bits(),
                        l.placement,
                    ],
                ),
                _ => words(data, &[l.refraction.to_bits(), l.depth.to_bits(), 0]),
            }
        }
        set_length(data, start + 4, start + 8)?;
    }

    Ok(())
}
pub(super) fn sprite_links(
    data: &mut Vec<u8>,
    ids: &mut [(u16, u16)],
    t: Traits,
    mac: bool,
) -> Result<()> {
    ids.sort_unstable();
    let children = ids
        .iter()
        .map(|&(direction, id)| Link {
            direction,
            id,
            part: IMAGE,
            opacity: 1.,
            scale: t.scale,
            device: t.device,
            appearance: t.appearance,
            gamut: t.gamut,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    write_links(data, &children, !mac)
}
