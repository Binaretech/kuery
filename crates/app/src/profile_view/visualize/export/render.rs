//! Rasterize the same scene for images and print, one PDF page at a time.
use super::graphics::Scene;
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref};
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg,
};

fn options() -> usvg::Options<'static> {
    let mut opts = usvg::Options {
        font_family: crate::assets::SANS_FAMILY.into(),
        ..Default::default()
    };
    for (name, data) in crate::assets::FONTS {
        if name.contains("IBMPlexSans") {
            opts.fontdb_mut().load_font_data(data.to_vec());
        }
    }
    opts
}

fn raster(svg: &str, opts: &usvg::Options<'_>) -> Result<Pixmap, String> {
    let tree = usvg::Tree::from_str(svg, opts).map_err(|e| e.to_string())?;
    let size = tree.size().to_int_size();
    let pixels = u64::from(size.width()) * u64::from(size.height());
    let scale = match pixels {
        ..=9_000_000 => 2,
        9_000_001..=36_000_000 => 1,
        _ => return Err("This image is too large. Export PDF or SVG instead.".into()),
    };
    let mut image = Pixmap::new(size.width() * scale, size.height() * scale)
        .ok_or("Could not allocate the image.")?;
    resvg::render(
        &tree,
        Transform::from_scale(scale as f32, scale as f32),
        &mut image.as_mut(),
    );
    Ok(image)
}

pub(super) fn png(scene: &Scene) -> Result<Vec<u8>, String> {
    raster(&scene.svg(), &options())?
        .encode_png()
        .map_err(|e| e.to_string())
}

pub(super) fn pdf(scene: &Scene) -> Result<Vec<u8>, String> {
    let opts = options();
    let mut pdf = Pdf::new();
    let root = Ref::new(2);
    pdf.catalog(Ref::new(1)).pages(root);
    let mut pages = Vec::new();
    for svg in scene.pages() {
        let id = 3 + pages.len() as i32 * 3;
        let (page_id, image_id, content_id) = (Ref::new(id), Ref::new(id + 1), Ref::new(id + 2));
        pages.push(page_id);
        let image = raster(&svg, &opts)?;
        let (w, h) = (image.width(), image.height());
        // Every scene has an opaque background, so no alpha mask is needed.
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for rgba in image.data().as_chunks::<4>().0 {
            rgb.extend_from_slice(&rgba[..3]);
        }
        let bytes = miniz_oxide::deflate::compress_to_vec_zlib(&rgb, 4);
        let mut object = pdf.image_xobject(image_id, &bytes);
        object.filter(Filter::FlateDecode);
        object.width(w as i32);
        object.height(h as i32);
        object.color_space().device_rgb();
        object.bits_per_component(8);
        object.finish();

        let name = Name(b"Report");
        let width = 792.;
        let height = width * h as f32 / w as f32;
        let mut page = pdf.page(page_id);
        page.parent(root);
        page.media_box(Rect::new(0., 0., width, height));
        page.contents(content_id);
        page.resources().x_objects().pair(name, image_id);
        page.finish();
        let mut content = Content::new();
        content.transform([width, 0., 0., height, 0., 0.]);
        content.x_object(name);
        pdf.stream(content_id, &content.finish());
    }
    pdf.pages(root).count(pages.len() as i32).kids(pages);
    Ok(pdf.finish())
}
