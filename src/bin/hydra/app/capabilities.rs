pub(super) fn feature_enabled(feature: &str) -> bool {
    [
        ("javascript", cfg!(feature = "javascript")),
        ("webcam", cfg!(feature = "webcam")),
        ("screen", cfg!(feature = "screen")),
        ("audio", cfg!(feature = "audio")),
        ("fft", cfg!(feature = "fft")),
        ("image_url", cfg!(feature = "image_url")),
        ("midi", cfg!(feature = "midi")),
        ("osc", cfg!(feature = "osc")),
        ("video", cfg!(feature = "video")),
        ("stream", cfg!(feature = "stream")),
        ("nsm", cfg!(feature = "nsm")),
    ]
    .into_iter()
    .any(|(name, enabled)| name == feature && enabled)
}
