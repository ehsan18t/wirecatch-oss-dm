//! GPUI caches each full-colour drawing by image id (D299).

use std::sync::{Arc, LazyLock};

use gpui_kit::{Image, ImageFormat, IntoElement, Pixels, Styled as _, img, px};

const SMALL_HEIGHT: Pixels = px(16.);
static SMALL: LazyLock<Arc<Image>> =
    LazyLock::new(|| image(include_bytes!("../../assets/icons/icon-16.svg")));
static REGULAR: LazyLock<Arc<Image>> =
    LazyLock::new(|| image(include_bytes!("../../assets/icons/icon.svg")));

fn image(svg: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.to_vec()))
}

pub fn mark(height: Pixels) -> impl IntoElement {
    let drawing = if height <= SMALL_HEIGHT {
        &SMALL
    } else {
        &REGULAR
    };
    img(Arc::clone(drawing)).size(height)
}
