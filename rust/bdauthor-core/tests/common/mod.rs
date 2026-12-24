//! Les messages du coeur sont en anglais ; ces essais verifient les textes francais.
#![allow(dead_code)]

/// Un encodeur materiel qui ne marche pas sur ce PC (`None` : ils marchent tous) : ces essais ne supposent rien du materiel.
pub fn missing_hardware(tools: &bdauthor_core::ffmpeg::Tools) -> Option<bdauthor_core::hwenc::VideoEncoder> {
    bdauthor_core::hwenc::VideoEncoder::HARDWARE.into_iter().find(|e| {
        !std::process::Command::new(&tools.ffmpeg)
            .args(["-v", "quiet", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=24:duration=0.5", "-pix_fmt", "nv12", "-c:v", e.codec(), "-f", "null", "-"])
            .status().unwrap().success()
    })
}

pub fn fr() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| bdauthor_core::i18n::set_table_from_json(include_str!("../../../bdauthor-gui/lang/fr.json")));
}
