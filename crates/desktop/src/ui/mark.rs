//! The full-colour mark (D298). GPUI caches the decoded SVG by image id.

use std::sync::{Arc, LazyLock};

use gpui_kit::{Image, ImageFormat, IntoElement, Pixels, Styled as _, img};

static MARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../assets/icons/icon.svg").to_vec(),
    ))
});

pub fn mark(height: Pixels) -> impl IntoElement {
    img(Arc::clone(&MARK)).size(height)
}
