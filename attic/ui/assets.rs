//! Kit controls may use any Lucide icon; the default `Assets` bundle is only curated.
//! Use the existing complete bundle rather than maintaining a second icon allowlist.
pub(super) use gpui_kit::assets::AllAssets as AppAssets;

#[cfg(test)]
mod tests {
    use super::AppAssets;
    use gpui_kit::{assets::IconName, AssetSource};

    #[test]
    fn gallery_and_transport_icons_have_embedded_svg_paths() {
        for icon in [IconName::Film, IconName::Trash, IconName::Play, IconName::Pause,
            IconName::Ellipsis, IconName::Star, IconName::StarFill, IconName::Volume2,
            IconName::VolumeX, IconName::ArrowLeft, IconName::ArrowRight] {
            let bytes = AppAssets.load(icon.path().as_ref()).unwrap().unwrap();
            assert!(std::str::from_utf8(&bytes).unwrap().contains("<svg") && bytes.len() > 100, "{icon:?}");
        }
    }
}
