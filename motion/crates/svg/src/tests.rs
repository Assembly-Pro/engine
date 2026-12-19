use super::*;

const BASIC: &[u8] = include_bytes!("../tests/fixtures/basic-shapes.svg");
const PATHS: &[u8] = include_bytes!("../tests/fixtures/paths-gradients.svg");

fn px(img: &assembly_motion_raster::Image, x: u32, y: u32) -> [f32; 4] {
    img.data[img.idx(x, y)]
}

fn near(a: [f32; 4], b: [f32; 4], tol: f32) -> bool {
    (0..4).all(|i| (a[i] - b[i]).abs() <= tol)
}

#[test]
fn basic_shapes_structure() {
    let d = parse(BASIC).unwrap();
    assert_eq!((d.width, d.height), (200.0, 100.0));
    assert_eq!(d.pixel_size(), (200, 100));
    // viewBox 400×200 into 200×100.
    assert!((d.root.transform.as_coeffs()[0] - 0.5).abs() < 1e-12);
    let shapes = d.flatten();
    assert_eq!(shapes.len(), 6);
    let (m, o, s) = shapes[1];
    assert_eq!(s.name, "box");
    assert!(matches!(s.geom, Geom::Rect { w, h, rx, .. } if w == 120.0 && h == 80.0 && rx == 12.0));
    assert!((o - 0.8).abs() < 1e-12);
    // translate(20 20) then the viewBox scale.
    let p = m * kurbo::Point::new(10.0, 10.0);
    assert!((p.x - 15.0).abs() < 1e-9 && (p.y - 15.0).abs() < 1e-9);
    let st = s.stroke.as_ref().unwrap();
    assert_eq!(st.width, 6.0);
    assert_eq!(st.paint, Paint::Color([1.0, 1.0, 1.0]));
    assert!(matches!(shapes[2].2.geom, Geom::Ellipse { rx, ry, .. } if rx == 30.0 && ry == 30.0));
    assert_eq!(shapes[3].2.fill_opacity, 0.75);
    assert!(shapes[4].2.fill.is_none());
    assert_eq!(shapes[4].2.stroke.as_ref().unwrap().join, Join::Round);
    assert_eq!(shapes[5].2.stroke.as_ref().unwrap().cap, Cap::Round);
}

#[test]
fn basic_shapes_raster() {
    let d = parse(BASIC).unwrap();
    let img = rasterize(&d, 200, 100, 1.0);
    let bg = [0x20 as f32 / 255.0, 0x28 as f32 / 255.0, 0x30 as f32 / 255.0, 1.0];
    assert!(near(px(&img, 2, 2), bg, 1e-3));
    // Inside the box: tomato at group opacity 0.8 over the background.
    let tomato = [1.0, 99.0 / 255.0, 71.0 / 255.0];
    let want = [0, 1, 2].map(|i| tomato[i] * 0.8 + bg[i] * 0.2);
    let got = px(&img, 45, 35);
    assert!(near(got, [want[0], want[1], want[2], 1.0], 2e-3), "{got:?} vs {want:?}");
    // Scaled ×2: the same point lands at double the coordinates, edges stay sharp.
    let big = rasterize(&d, 400, 200, 2.0);
    assert!(near(px(&big, 90, 70), got, 2e-3));
}

#[test]
fn paths_gradients_css_use() {
    let d = parse(PATHS).unwrap();
    assert_eq!(d.pixel_size(), (160, 120));
    let shapes = d.flatten();
    assert_eq!(shapes.len(), 6, "{:?}", shapes.iter().map(|s| &s.2.name).collect::<Vec<_>>());
    // CSS class → gradient fill.
    let Some(Paint::Gradient(g)) = &shapes[0].2.fill else { panic!("gradient expected") };
    assert!(g.bbox_units);
    assert_eq!(g.stops.len(), 2);
    assert_eq!(shapes[1].2.fill_rule, FillRule::EvenOdd);
    // #wave: id selector beats nothing; stroke from CSS.
    assert!(shapes[2].2.fill.is_none());
    assert_eq!(shapes[2].2.stroke.as_ref().unwrap().width, 5.0);
    // use → the referenced path with the use's fill, translated.
    assert_eq!(shapes[4].2.fill, Some(Paint::Color([128.0 / 255.0, 0.0, 128.0 / 255.0])));
    let p = shapes[4].0 * kurbo::Point::new(0.0, 0.0);
    assert!((p.x - 100.0).abs() < 1e-9 && (p.y - 110.0).abs() < 1e-9);
    assert_eq!(shapes[5].2.stroke.as_ref().unwrap().dash, Some((vec![4.0, 2.0], 0.0)));

    let img = rasterize(&d, 160, 120, 1.0);
    // Vertical gradient: yellow at the top, red at the bottom.
    let top = px(&img, 40, 11);
    let bottom = px(&img, 40, 48);
    assert!(top[1] > 0.7 && bottom[1] < 0.3, "{top:?} {bottom:?}");
    // Even-odd hole.
    assert_eq!(px(&img, 120, 35)[3], 0.0);
    assert!(px(&img, 95, 15)[3] > 0.99);
    // Radial gradient: white centre.
    let c = px(&img, 40, 90);
    assert!(c[0] > 0.9 && c[3] > 0.9, "{c:?}");
}

#[test]
fn malformed_input() {
    assert!(parse(b"<html/>").is_err());
    assert!(parse(b"not xml").is_err());
    let d = parse(b"<svg xmlns='http://www.w3.org/2000/svg'><path d='M0 0 L 10'/><rect width='-5' height='5'/><image href='x.png'/></svg>").unwrap();
    assert_eq!(d.pixel_size(), (300, 150));
    assert_eq!(d.skipped, vec!["image".to_string()]);
    assert!(looks_like_svg(BASIC));
    assert!(!looks_like_svg(b"\x89PNG"));
}

#[test]
fn transforms() {
    let m = parse_transform("translate(10,20) rotate(90) scale(2 3)");
    let p = m * kurbo::Point::new(1.0, 1.0);
    assert!((p.x - 7.0).abs() < 1e-9 && (p.y - 22.0).abs() < 1e-9, "{p:?}");
    let m = parse_transform("matrix(1 0 0 1 5 6) skewX(45)");
    let p = m * kurbo::Point::new(0.0, 1.0);
    assert!((p.x - 6.0).abs() < 1e-9 && (p.y - 7.0).abs() < 1e-9);
}

#[test]
fn deep_nesting_errors_instead_of_overflowing_the_stack() {
    // 100 000 nested groups overflowed the XML parser's stack and aborted the process.
    let deep = |n: usize| format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{}<rect width=\"5\" height=\"5\"/>{}</svg>", "<g>".repeat(n), "</g>".repeat(n));
    assert!(matches!(crate::parse(deep(100_000).as_bytes()), Err(crate::Error::Xml(_))));
    assert!(crate::parse(deep(100).as_bytes()).is_ok());
    // Comments, CDATA, quoted '>' and self-closing tags don't count.
    let s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><!-- {} --><![CDATA[{}]]><g title=\"a>b\">{}</g></svg>",
        "<g>".repeat(1000),
        "<g>".repeat(1000),
        "<rect/>".repeat(1000)
    );
    assert_eq!(crate::xml_depth(&s), 2);
    assert!(crate::parse(s.as_bytes()).is_ok());
}

#[test]
fn rules_after_keyframes_and_media_still_apply() {
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><style>@keyframes spin { from { opacity: 0 } to { opacity: 1 } } @media (x) { rect { fill: red } } .a { fill: #00ff00 }</style><rect class='a' width='5' height='5'/></svg>";
    let d = parse(svg).unwrap();
    assert_eq!(d.flatten()[0].2.fill, Some(Paint::Color([0.0, 1.0, 0.0])));
}

#[test]
fn use_fan_out_is_bounded() {
    // 8 levels of 10 uses = 1e8 rects: parsing hung for minutes before the element budget.
    let mut s = String::from("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'><defs><rect id='a0' width='1' height='1'/>");
    for i in 1..9 {
        s += &format!("<g id='a{i}'>{}</g>", format!("<use href='#a{}'/>", i - 1).repeat(10));
    }
    s += "</defs><use href='#a8'/></svg>";
    let t = std::time::Instant::now();
    assert!(matches!(parse(s.as_bytes()), Err(Error::TooLarge)));
    assert!(t.elapsed().as_secs() < 5);
}

#[test]
fn text_draws_as_glyph_outlines() {
    let svg = |extra: &str| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 200 100'><style>.t{{font:bold 40px sans-serif;fill:#fff}}</style>\
             <text x='100' y='60' class='t' {extra}>Hi <tspan fill='red'>there</tspan></text></svg>"
        )
    };
    let d = parse(svg("").as_bytes()).unwrap();
    assert!(d.skipped.is_empty());
    let shapes = d.flatten();
    assert_eq!(shapes.len(), 2);
    assert_eq!(shapes[1].2.fill, Some(Paint::Color([1.0, 0.0, 0.0])));
    let bounds = |d: &Doc| {
        let b = d.flatten().iter().map(|(m, _, s)| kurbo::Shape::bounding_box(&(*m * s.geom.to_path()))).reduce(|a, b| a.union(b)).unwrap();
        (b.x0, b.x1, b.y1)
    };
    let (x0, _, y1) = bounds(&d);
    assert!((x0 - 100.0).abs() < 6.0 && (y1 - 60.0).abs() < 2.0, "starts at x, sits on the baseline: {x0} {y1}");
    let (x0, x1, _) = bounds(&parse(svg("text-anchor='middle'").as_bytes()).unwrap());
    assert!(((x0 + x1) / 2.0 - 100.0).abs() < 4.0, "centered on x: {x0}..{x1}");
    let img = rasterize(&d, 200, 100, 1.0);
    assert!(img.data.iter().filter(|p| p[3] > 0.5).count() > 300);
}

#[test]
fn css_custom_properties_resolve() {
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><style>:root{--c:#00ff00}.a{fill:var(--c)}.b{fill:var(--none, #0000ff)}</style><rect class='a' width='5' height='5'/><rect class='b' width='5' height='5'/></svg>";
    let d = parse(svg).unwrap();
    assert_eq!(d.flatten()[0].2.fill, Some(Paint::Color([0.0, 1.0, 0.0])));
    assert_eq!(d.flatten()[1].2.fill, Some(Paint::Color([0.0, 0.0, 1.0])));
}

#[test]
fn embedded_data_uri_images_are_kept() {
    let mut png = std::io::Cursor::new(vec![]);
    image::RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 255, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::new();
    for c in png.get_ref().chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            b64.push(if k <= c.len() { B64[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
        }
    }
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='100' height='100'>\
         <image x='10' y='10' width='80' height='80' xlink:href='data:image/png;base64,{b64}'/></svg>"
    );
    let d = parse(svg.as_bytes()).unwrap();
    assert!(d.skipped.is_empty(), "{:?}", d.skipped);
    fn images(g: &Group) -> usize {
        g.children
            .iter()
            .map(|c| match c {
                Node::Group(s) => images(s),
                Node::Image(i) => usize::from(i.width == 4 && i.height == 2),
                Node::Shape(_) | Node::Text(_) => 0,
            })
            .sum()
    }
    assert_eq!(images(&d.root), 1);
    let img = rasterize(&d, 100, 100, 1.0);
    // 4×2 fitted into 80×80: 80×40, centred vertically (y 30..70).
    assert!(img.get(50, 50)[2] > 0.9, "{:?}", img.get(50, 50));
    assert!(img.get(50, 20)[3] < 0.1, "{:?}", img.get(50, 20));
}

/// `<text>` lines are editable [`Text`] nodes (runs with their font, size and fill; the anchor point; drawn by their
/// outlines); text a text layer cannot show the same way stays outlines with the reason.
#[test]
fn text_lines_are_editable_text_nodes() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100">
<text x="100" y="40" font-size="20" fill="#ff0000" text-anchor="middle">Hi <tspan font-weight="bold" fill="#0000ff">there</tspan></text>
<text font-size="10"><tspan x="5" y="80">one</tspan><tspan x="5" dy="12">two</tspan></text>
<text x="5" y="20" font-family="Nope Sans" letter-spacing="3">spaced</text>
</svg>"##;
    let d = parse(svg.as_bytes()).unwrap();
    fn texts(nodes: &[Node], out: &mut Vec<Text>) {
        for n in nodes {
            match n {
                Node::Group(g) => texts(&g.children, out),
                Node::Text(t) => out.push(t.clone()),
                _ => {}
            }
        }
    }
    let mut t = vec![];
    texts(&d.root.children, &mut t);
    assert_eq!(t.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Hi there", "one", "two"]);
    let hi = &t[0];
    assert_eq!((hi.origin, hi.anchor), ((100.0, 40.0), 0.5));
    assert_eq!(hi.runs.iter().map(|r| (r.text.as_str(), r.style.as_str())).collect::<Vec<_>>(), [("Hi ", "Regular"), ("there", "Bold")]);
    assert_eq!(hi.runs[1].fill, Some(([0.0, 0.0, 1.0], 1.0)));
    assert!(!hi.outline.is_empty());
    assert_eq!((t[1].origin, t[2].origin), ((5.0, 80.0), (5.0, 92.0)), "each positioned tspan is its own line");
    assert_eq!(d.outlined, ["letter spacing, decoration or vertical writing"]);
    // the text still draws (its outlines)
    let img = rasterize(&d, 200, 100, 1.0).to_rgba8();
    assert!(img.chunks_exact(4).filter(|p| p[0] > 200 && p[2] < 80).count() > 20, "red text drawn");
}
