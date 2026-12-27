use super::*;

/// The media type of an image file nexo attaches as an image, by its extension.
pub(in crate::turn) fn image_type(p: &Path) -> Option<&'static str> {
    match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// The largest image attached (the vendors take about 5 MB).
pub(in crate::turn) const IMAGE_BYTES: usize = 5_000_000;

/// A text file attached whole: its path, its bytes and the line that heads it.
pub(in crate::turn) type Whole = (PathBuf, Vec<u8>, String);

/// The fence around `text`: three backticks, or one more than the longest run of them in it, so that no line of
/// a file closes its own block and reads as what follows it.
pub(in crate::turn) fn fence_of(text: &str) -> String {
    let (mut longest, mut run) = (0, 0);
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    "`".repeat(longest.max(2) + 1)
}

/// The text `s` of the file at `p` under the line `header`, fenced, its keys and passwords masked.
pub(in crate::turn) fn fenced(header: &str, p: &Path, s: &str) -> String {
    let shown = nexo_core::secrets::hide(s);
    let note = if matches!(shown, std::borrow::Cow::Owned(_)) {
        format!("\n{}", nexo_core::secrets::NOTE)
    } else {
        String::new()
    };
    let s: &str = &shown;
    let fence = fence_of(s);
    let ext = p.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    format!("{header}\n{fence}{ext}\n{}\n{fence}{note}", s.trim_end_matches('\n'))
}

/// The text of a request with the person's `@file` attachments as fenced blocks, the images
/// among them as image parts, and the text files attached whole.
pub(in crate::turn) fn expand_attachments(
    text: String,
    attachments: &[Attachment],
    cwd: &Path,
    offer: crate::hint_cmd::Offer,
    added: &mut Vec<AddedPart>,
) -> (String, Vec<Part>, Vec<Whole>) {
    use base64::Engine;
    let mut out = text;
    let mut images = Vec::new();
    let mut whole = Vec::new();
    // what each attachment appended to the text is what nexo added for it: told as the next one starts
    let mut open: Option<(usize, String)> = None;
    let close = |out: &str, open: &mut Option<(usize, String)>, added: &mut Vec<AddedPart>| {
        if let Some((from, label)) = open.take() {
            if out.len() > from {
                added.push(AddedPart::new(AddedKind::File, label, out[from..].trim_matches('\n')));
            }
        }
    };
    for a in attachments {
        close(&out, &mut open, added);
        let p = if a.path.is_absolute() { a.path.clone() } else { cwd.join(&a.path) };
        let shown = a.path.display();
        open = Some((out.len(), shown.to_string()));
        if let Some(media_type) = image_type(&p) {
            match std::fs::read(&p) {
                Ok(bytes) if bytes.len() > IMAGE_BYTES => out.push_str(&format!(
                    "\n\n@{shown}: not attached, the image is {} bytes (5 MB at most)",
                    bytes.len()
                )),
                Ok(bytes) => {
                    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    images.push(Part::Image {
                        source: ImageSource::Base64 { media_type: media_type.into(), data: data.into() },
                    });
                    out.push_str(&format!("\n\n@{shown}: attached as an image"));
                }
                Err(e) => out.push_str(&format!("\n\n@{shown}: not attached ({e})")),
            }
            continue;
        }
        // a compiled program is told by what it is and the call that reads it, read from its first bytes only
        if let Some(kind) = nexo_binmagic::kind_at(&p) {
            let size = std::fs::metadata(&p).ok().map(|m| m.len());
            let about = nexo_tools::program::about(&kind, size, &shown.to_string(), offer.bin);
            out.push_str(&format!("\n\n@{shown}: not attached: {about}"));
            continue;
        }
        match std::fs::read(&p) {
            Ok(bytes) if bytes.len() > ATTACHMENT_BYTES => {
                out.push_str(&format!("\n\n@{shown}: not attached, it is {} bytes (read it in parts)", bytes.len()))
            }
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(s) => {
                    let header = attached_header(&shown.to_string());
                    out.push_str(&format!("\n\n{}", fenced(&header, &p, &s)));
                    whole.push((p.clone(), s.into_bytes(), header));
                }
                Err(_) => out.push_str(&format!("\n\n@{shown}: not attached, it is not text")),
            },
            Err(e) => out.push_str(&format!("\n\n@{shown}: not attached ({e})")),
        }
    }
    close(&out, &mut open, added);
    (out, images, whole)
}
