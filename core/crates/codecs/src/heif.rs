//! HEIF image items (ISO/IEC 23008-12), shared by the AVIF opener ([`crate::avif`]) and the
//! pure-Rust HEIC reader (`assembly-platform`): the `meta` box (`pitm`, `iinf`, `iloc`, `iref`,
//! `iprp`/`ipco`/`ipma`, `idat`), item data, and the transformative properties (`clap` crop,
//! `irot` rotation, `imir` mirror) applied to a decoded picture in association order.

use assembly_frame::VideoFrame;

/// A property of an image item.
#[derive(Clone, Debug)]
pub enum Prop {
    /// HEVC decoder configuration (`hvcC` body).
    Hvcc(Vec<u8>),
    /// AV1 decoder configuration (`av1C` body).
    Av1c(Vec<u8>),
    /// Image size (`ispe`).
    Size(u32, u32),
    /// Anti-clockwise quarter turns (`irot`).
    Rot(u8),
    /// Mirror (`imir`) about a horizontal axis (top-bottom flip) when true, a vertical one
    /// (left-right) when false.
    Mirror(bool),
    /// Clean aperture (`clap`): width, height, horizontal and vertical offset of the centre, each
    /// as (numerator, denominator).
    Clap([(i64, i64); 4]),
    /// Auxiliary image type (`auxC`): its URN.
    AuxType(String),
    /// ICC profile (`colr` `prof` / `rICC`).
    Icc(Vec<u8>),
    /// nclx: primaries, transfer, matrix, full range.
    Nclx(u16, u16, u16, bool),
    Other,
}

/// One item of the file.
pub struct Item {
    pub id: u32,
    /// Item type (`hvc1`, `av01`, `grid`, `Exif`...).
    pub kind: [u8; 4],
    /// Construction method (0 file offset, 1 `idat`) and extents (offset, length; 0 = to the end).
    pub method: u8,
    pub extents: Vec<(u64, u64)>,
    /// Property indexes (1-based into `ipco`), in association order.
    pub props: Vec<u16>,
    /// `dimg` references (grid tiles), in order.
    pub tiles: Vec<u32>,
    /// `auxl` references: the items this one is an auxiliary image of.
    pub aux_of: Vec<u32>,
    /// `prem` references: the colour is premultiplied by the alpha of these items.
    pub prem_by: Vec<u32>,
}

/// The `meta` box of an HEIF file.
pub struct Meta {
    pub primary: u32,
    pub items: Vec<Item>,
    pub props: Vec<Prop>,
    idat: Option<(usize, usize)>,
}

/// Boxes in `data[start..end]`: (type, payload start, payload end).
pub fn boxes(data: &[u8], start: usize, end: usize) -> Result<Vec<([u8; 4], usize, usize)>, String> {
    let mut out = Vec::new();
    let mut p = start;
    let end = end.min(data.len());
    while p + 8 <= end {
        let size32 = be32(data, p)? as u64;
        let kind: [u8; 4] = data[p + 4..p + 8].try_into().map_err(|_| "box type")?;
        let (header, size) = match size32 {
            0 => (8, (end - p) as u64),
            1 => (16, be64(data, p + 8)?),
            s => (8, s),
        };
        if size < header as u64 || size > (end - p) as u64 {
            return Err(format!("damaged '{}' box", String::from_utf8_lossy(&kind)));
        }
        out.push((kind, p + header, p + size as usize));
        p += size as usize;
    }
    Ok(out)
}

pub fn be16(d: &[u8], p: usize) -> Result<u16, String> {
    d.get(p..p + 2).map(|b| u16::from_be_bytes([b[0], b[1]])).ok_or_else(|| "truncated".into())
}
pub fn be32(d: &[u8], p: usize) -> Result<u32, String> {
    d.get(p..p + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| "truncated".into())
}
fn be64(d: &[u8], p: usize) -> Result<u64, String> {
    d.get(p..p + 8).and_then(|b| b.try_into().ok()).map(u64::from_be_bytes).ok_or_else(|| "truncated".into())
}
/// A big-endian unsigned of `n` bytes (0, 4 or 8; 2 for item ids) at `*p`, advancing `*p`.
fn uint(d: &[u8], p: &mut usize, n: usize) -> Result<u64, String> {
    let v = match n {
        0 => 0,
        2 => be16(d, *p)? as u64,
        4 => be32(d, *p)? as u64,
        8 => be64(d, *p)?,
        _ => return Err(format!("field size {n}")),
    };
    *p += n;
    Ok(v)
}
pub fn byte(d: &[u8], p: usize) -> Result<u8, String> {
    d.get(p).copied().ok_or_else(|| "truncated".into())
}

/// Auxiliary type URNs of an alpha plane (MPEG-B CICP, as AVIF names it; HEVC's, as HEIC and the
/// system AVIF encoder write it).
const ALPHA_URNS: [&str; 2] = ["urn:mpeg:mpegB:cicp:systems:auxiliary:alpha", "urn:mpeg:hevc:2015:auxid:1"];

impl Meta {
    pub fn parse(d: &[u8]) -> Result<Meta, String> {
        let (_, ms, me) = boxes(d, 0, d.len())?.into_iter().find(|b| &b.0 == b"meta").ok_or("no 'meta' box")?;
        // full box: version + flags
        let mut m = Meta { primary: 0, items: Vec::new(), props: Vec::new(), idat: None };
        let mut assoc: Vec<(u32, Vec<u16>)> = Vec::new();
        let mut refs: Vec<([u8; 4], u32, Vec<u32>)> = Vec::new();
        let mut locs: Vec<(u32, u8, Vec<(u64, u64)>)> = Vec::new();
        for (kind, s, e) in boxes(d, ms + 4, me)? {
            let v = byte(d, s)?;
            match &kind {
                b"pitm" => m.primary = if v == 0 { be16(d, s + 4)? as u32 } else { be32(d, s + 4)? },
                b"iinf" => {
                    let first = if v == 0 { s + 6 } else { s + 8 };
                    for (k, is, _) in boxes(d, first, e)? {
                        let iv = byte(d, is)?;
                        if &k != b"infe" || iv < 2 {
                            continue;
                        }
                        let (id, at) = if iv == 2 { (be16(d, is + 4)? as u32, is + 6) } else { (be32(d, is + 4)?, is + 8) };
                        let kind: [u8; 4] = d.get(at + 2..at + 6).and_then(|b| b.try_into().ok()).ok_or("truncated 'infe'")?;
                        m.items.push(Item {
                            id,
                            kind,
                            method: 0,
                            extents: Vec::new(),
                            props: Vec::new(),
                            tiles: Vec::new(),
                            aux_of: Vec::new(),
                            prem_by: Vec::new(),
                        });
                    }
                }
                b"iloc" => {
                    let a = byte(d, s + 4)?;
                    let b = byte(d, s + 5)?;
                    let (off_n, len_n, base_n) = ((a >> 4) as usize, (a & 15) as usize, (b >> 4) as usize);
                    let idx_n = if v == 1 || v == 2 { (b & 15) as usize } else { 0 };
                    let mut p = s + 6;
                    let count = if v < 2 { uint(d, &mut p, 2)? } else { uint(d, &mut p, 4)? };
                    for _ in 0..count {
                        let id = if v < 2 { uint(d, &mut p, 2)? } else { uint(d, &mut p, 4)? } as u32;
                        let method = if v == 1 || v == 2 { (uint(d, &mut p, 2)? & 15) as u8 } else { 0 };
                        p += 2; // data_reference_index
                        let base = uint(d, &mut p, base_n)?;
                        let n = uint(d, &mut p, 2)?;
                        let mut ext = Vec::new();
                        for _ in 0..n {
                            uint(d, &mut p, idx_n)?;
                            let o = uint(d, &mut p, off_n)?;
                            let l = uint(d, &mut p, len_n)?;
                            ext.push((base.checked_add(o).ok_or("extent offset")?, l));
                        }
                        locs.push((id, method, ext));
                    }
                }
                b"iref" => {
                    for (k, rs, re) in boxes(d, s + 4, e)? {
                        let mut p = rs;
                        let n = if v == 0 { 2 } else { 4 };
                        let from = uint(d, &mut p, n)? as u32;
                        let count = uint(d, &mut p, 2)?;
                        let to = (0..count).map(|_| uint(d, &mut p, n).map(|x| x as u32)).collect::<Result<Vec<_>, _>>()?;
                        if p > re {
                            return Err("damaged 'iref'".into());
                        }
                        refs.push((k, from, to));
                    }
                }
                b"iprp" => {
                    for (k, ps, pe) in boxes(d, s, e)? {
                        match &k {
                            b"ipco" => {
                                for (pk, qs, qe) in boxes(d, ps, pe)? {
                                    m.props.push(Prop::parse(d, &pk, qs, qe)?);
                                }
                            }
                            b"ipma" => {
                                let (av, flags) = (byte(d, ps)?, byte(d, ps + 3)?);
                                let mut p = ps + 4;
                                let count = uint(d, &mut p, 4)?;
                                for _ in 0..count {
                                    let id = if av < 1 { uint(d, &mut p, 2)? } else { uint(d, &mut p, 4)? } as u32;
                                    let n = byte(d, p)?;
                                    p += 1;
                                    let mut list = Vec::new();
                                    for _ in 0..n {
                                        let ix = if flags & 1 != 0 { uint(d, &mut p, 2)? as u16 & 0x7fff } else { (byte(d, p)? & 0x7f) as u16 };
                                        if flags & 1 == 0 {
                                            p += 1;
                                        }
                                        list.push(ix);
                                    }
                                    assoc.push((id, list));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                b"idat" => m.idat = Some((s, e)),
                _ => {}
            }
        }
        let refs_of = |kind: &[u8; 4], id: u32| -> Vec<u32> { refs.iter().filter(|r| &r.0 == kind && r.1 == id).flat_map(|r| r.2.iter().copied()).collect() };
        for it in &mut m.items {
            if let Some((_, method, ext)) = locs.iter().find(|l| l.0 == it.id) {
                (it.method, it.extents) = (*method, ext.clone());
            }
            it.props = assoc.iter().filter(|a| a.0 == it.id).flat_map(|a| a.1.iter().copied()).collect();
            it.tiles = refs_of(b"dimg", it.id);
            it.aux_of = refs_of(b"auxl", it.id);
            it.prem_by = refs_of(b"prem", it.id);
        }
        Ok(m)
    }

    pub fn item(&self, id: u32) -> Result<&Item, String> {
        self.items.iter().find(|i| i.id == id).ok_or_else(|| format!("no image item {id}"))
    }

    /// The item's properties, in association order.
    pub fn props<'a>(&'a self, item: &'a Item) -> impl Iterator<Item = &'a Prop> + 'a {
        item.props.iter().filter_map(|&i| (i as usize).checked_sub(1).and_then(|i| self.props.get(i)))
    }

    /// The item's bytes (its extents joined).
    pub fn data(&self, d: &[u8], item: &Item) -> Result<Vec<u8>, String> {
        let (base, end) = match item.method {
            0 => (0, d.len()),
            1 => self.idat.ok_or("item in a missing 'idat'")?,
            m => return Err(format!("item construction method {m}")),
        };
        let mut out = Vec::new();
        for &(o, l) in &item.extents {
            let a = base.checked_add(usize::try_from(o).map_err(|_| "extent offset")?).ok_or("extent offset")?;
            let b = if l == 0 { end } else { a.checked_add(usize::try_from(l).map_err(|_| "extent length")?).ok_or("extent length")? };
            out.extend_from_slice(d.get(a..b).filter(|_| b <= end).ok_or("extent outside the file")?);
        }
        Ok(out)
    }

    /// The alpha plane item of `master` (an auxiliary image with an alpha type), if any.
    pub fn alpha_of(&self, master: u32) -> Option<&Item> {
        self.items
            .iter()
            .find(|i| i.aux_of.contains(&master) && self.props(i).any(|p| matches!(p, Prop::AuxType(u) if ALPHA_URNS.contains(&u.trim_end_matches('\0')))))
    }

    /// A `grid` item's layout: rows, columns, output width and height.
    pub fn grid_layout(&self, d: &[u8], item: &Item) -> Result<(usize, usize, u32, u32), String> {
        let g = self.data(d, item)?;
        let flags = byte(&g, 1)?;
        let (rows, cols) = (byte(&g, 2)? as usize + 1, byte(&g, 3)? as usize + 1);
        let (ow, oh) = if flags & 1 != 0 { (be32(&g, 4)?, be32(&g, 8)?) } else { (be16(&g, 4)? as u32, be16(&g, 6)? as u32) };
        if item.tiles.len() != rows * cols {
            return Err(format!("grid of {rows}x{cols} with {} tiles", item.tiles.len()));
        }
        Ok((rows, cols, ow, oh))
    }

    /// `frame` (the item's decoded picture) with the item's crop, rotation and mirroring applied,
    /// in association order (MIAF writes them as crop, rotation, mirror).
    pub fn transformed(&self, item: &Item, mut frame: VideoFrame) -> VideoFrame {
        for p in self.props(item) {
            frame = match *p {
                Prop::Rot(q) => frame.rotated((4 - q % 4) % 4),
                Prop::Mirror(top_bottom) => frame.mirrored(top_bottom),
                Prop::Clap(c) => match clap_rect(c, frame.width, frame.height) {
                    Some((x, y, w, h)) => frame.cropped(x, y, w, h),
                    None => frame,
                },
                _ => frame,
            };
        }
        frame
    }
}

/// The pixel rectangle (left, top, width, height) of a clean aperture on a `w`×`h` picture (ISO/IEC
/// 14496-12 `clap`: the aperture is centred at (w - 1) / 2 + horizontal offset, likewise
/// vertically), rounded to whole pixels; `None` when it is degenerate.
fn clap_rect(c: [(i64, i64); 4], w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
    let f = |(n, d): (i64, i64)| (d != 0).then(|| n as f64 / d as f64);
    let (cw, ch, ox, oy) = (f(c[0])?, f(c[1])?, f(c[2])?, f(c[3])?);
    let left = (ox + (w as f64 - 1.0) / 2.0 - (cw - 1.0) / 2.0).round();
    let top = (oy + (h as f64 - 1.0) / 2.0 - (ch - 1.0) / 2.0).round();
    let (cw, ch) = (cw.round(), ch.round());
    let ok = |v: f64, lim: u32| v.is_finite() && v >= 0.0 && v <= lim as f64;
    (ok(left, w) && ok(top, h) && cw >= 1.0 && ch >= 1.0 && left + cw <= w as f64 && top + ch <= h as f64).then_some((
        left as u32,
        top as u32,
        cw as u32,
        ch as u32,
    ))
}

impl Prop {
    fn parse(d: &[u8], kind: &[u8; 4], s: usize, e: usize) -> Result<Prop, String> {
        Ok(match kind {
            b"hvcC" => Prop::Hvcc(d.get(s..e).unwrap_or_default().to_vec()),
            b"av1C" => Prop::Av1c(d.get(s..e).unwrap_or_default().to_vec()),
            b"ispe" => Prop::Size(be32(d, s + 4)?, be32(d, s + 8)?),
            b"irot" => Prop::Rot(byte(d, s)? & 3),
            // axis 0 flips top to bottom, 1 left to right (as the system encoder writes EXIF
            // orientations 4 and 2, and as other readers take it)
            b"imir" => Prop::Mirror(byte(d, s)? & 1 == 0),
            b"clap" => {
                let v = |k: usize| be32(d, s + k * 4);
                // widths and heights are unsigned, offsets signed; denominators unsigned
                Prop::Clap([
                    (v(0)? as i64, v(1)? as i64),
                    (v(2)? as i64, v(3)? as i64),
                    (v(4)? as i32 as i64, v(5)? as i64),
                    (v(6)? as i32 as i64, v(7)? as i64),
                ])
            }
            // full box: version + flags, then a null-terminated URN
            b"auxC" => {
                let urn = d.get(s + 4..e).unwrap_or_default();
                let urn = urn.split(|&b| b == 0).next().unwrap_or_default();
                Prop::AuxType(String::from_utf8_lossy(urn).into_owned())
            }
            b"colr" => match d.get(s..s + 4) {
                Some(b"nclx") => Prop::Nclx(be16(d, s + 4)?, be16(d, s + 6)?, be16(d, s + 8)?, byte(d, s + 10)? & 0x80 != 0),
                Some(b"prof" | b"rICC") => Prop::Icc(d.get(s + 4..e).unwrap_or_default().to_vec()),
                _ => Prop::Other,
            },
            _ => Prop::Other,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red(f: &VideoFrame) -> Vec<u8> {
        f.to_rgba8().chunks(4).map(|p| p[0]).collect()
    }

    #[test]
    fn quarter_turns_mirrors_and_crops() {
        let meta = |props: Vec<Prop>| Meta {
            primary: 1,
            items: vec![Item {
                id: 1,
                kind: *b"av01",
                method: 0,
                extents: Vec::new(),
                props: (1..=props.len() as u16).collect(),
                tiles: Vec::new(),
                aux_of: Vec::new(),
                prem_by: Vec::new(),
            }],
            props,
            idat: None,
        };
        // 2x1: red, green
        let src = VideoFrame::rgba8(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]);
        let apply = |props: Vec<Prop>| {
            let m = meta(props);
            m.transformed(&m.items[0], src.clone())
        };
        // a quarter turn anti-clockwise puts the right pixel (green) on top
        let ccw = apply(vec![Prop::Rot(1)]);
        assert_eq!((ccw.width, ccw.height), (1, 2));
        assert_eq!(&ccw.to_rgba8()[..4], &[0, 255, 0, 255]);
        assert_eq!(&apply(vec![Prop::Rot(3)]).to_rgba8()[..4], &[255, 0, 0, 255]);
        let half = apply(vec![Prop::Rot(2)]);
        assert_eq!((half.width, half.height, &half.to_rgba8()[..4]), (2, 1, &[0, 255, 0, 255][..]));
        assert_eq!(&apply(vec![Prop::Mirror(false)]).to_rgba8()[..4], &[0, 255, 0, 255]);
        assert_eq!(apply(vec![Prop::Mirror(true)]).to_rgba8(), src.to_rgba8());

        // 4x2 [0 1 2 3 / 4 5 6 7]: a centred 2x2 aperture is columns 1..3; an offset of +1 moves it right
        let src = VideoFrame::rgba8(4, 2, (0..8u8).flat_map(|i| [i, 0, 0, 255]).collect());
        let m = meta(vec![Prop::Clap([(2, 1), (2, 1), (0, 1), (0, 1)])]);
        assert_eq!(red(&m.transformed(&m.items[0], src.clone())), [1, 2, 5, 6]);
        let m = meta(vec![Prop::Clap([(2, 1), (1, 1), (2, 2), (1, 2)])]);
        assert_eq!(red(&m.transformed(&m.items[0], src.clone())), [6, 7]);
        // degenerate apertures are ignored
        for c in [[(0, 1), (2, 1), (0, 1), (0, 1)], [(2, 0), (2, 1), (0, 1), (0, 1)], [(4, 1), (2, 1), (9, 1), (0, 1)]] {
            let m = meta(vec![Prop::Clap(c)]);
            assert_eq!(red(&m.transformed(&m.items[0], src.clone())), red(&src));
        }
        // in association order: crop to the right half, then a quarter turn
        let m = meta(vec![Prop::Clap([(2, 1), (2, 1), (1, 1), (0, 1)]), Prop::Rot(1)]);
        assert_eq!(red(&m.transformed(&m.items[0], src)), [3, 7, 2, 6]);
    }

    #[test]
    fn damaged_meta_is_an_error() {
        assert!(Meta::parse(b"").is_err());
        assert!(Meta::parse(b"\0\0\0\x10ftypheic\0\0\0\0").is_err());
        assert!(Meta::parse(b"\0\0\0\x10ftypheic\0\0\0\0\xff\0\0\0meta").is_err());
    }
}
