//! Read-only summary view for large binary GGUF model files.
use super::view::{small, tone};
use rune::{El, ScrollSpec, TextStyle, col, row, text};
use serde_json::Value;

const LABEL: TextStyle = TextStyle::new(12., 440.).lh(16.);
const BODY: TextStyle = TextStyle::new(13., 440.).lh(19.);

fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn stat(label: &str, value: String) -> El {
    col()
        .grow(1.)
        .min_w(0.)
        .gap(2.)
        .child(small(label))
        .child(text(value).font(BODY).color(tone("text-text-base")))
}

fn heading(label: &str) -> El {
    text(label.to_owned())
        .font(TextStyle::new(14., 560.).lh(20.))
        .color(tone("text-text-base"))
}

pub(super) fn view(path: &str, data: &Value) -> El {
    let metadata = data["metadata"].as_array().cloned().unwrap_or_default();
    let tensors = data["tensors"].as_array().cloned().unwrap_or_default();
    let mut out = col()
        .key("gguf-inspector")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(12.)
        .padding(16.)
        .scroll(ScrollSpec::default());
    out = out
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(heading("GGUF model"))
                .child(small("Read-only binary inspector").grow(1.))
                .child(small(path).truncate()),
        )
        .child(
            row()
                .w_full()
                .gap(16.)
                .padding(12.)
                .radius(8.)
                .fill(tone("background-bg-layer-01"))
                .children([
                    stat("Format", format!("GGUF v{}", data["version"].as_u64().unwrap_or(0))),
                    stat("File size", size(data["fileSize"].as_u64().unwrap_or(0))),
                    stat("Tensors", data["tensorCount"].as_u64().unwrap_or(0).to_string()),
                    stat("Metadata", data["metadataCount"].as_u64().unwrap_or(0).to_string()),
                    stat("Alignment", format!("{} B", data["alignment"].as_u64().unwrap_or(32))),
                ]),
        )
        .child(small(&format!(
            "Tensor data starts at byte {}. The model weights stay on disk and are not loaded into the editor.",
            data["dataOffset"].as_u64().unwrap_or(0)
        )));

    out = out.child(heading("Metadata"));
    if metadata.is_empty() {
        out = out.child(small("No metadata entries were found."));
    }
    for entry in metadata {
        out = out.child(
            row()
                .w_full()
                .gap(12.)
                .padding(6.)
                .border_sides([0., 0., 1., 0.], tone("border-border-muted"))
                .child(
                    text(entry["key"].as_str().unwrap_or("(unknown key)").to_owned())
                        .font(LABEL)
                        .color(tone("text-text-muted"))
                        .w(240.)
                        .min_w(0.)
                        .wrap_anywhere(),
                )
                .child(
                    text(entry["value"].as_str().unwrap_or("").to_owned())
                        .font(BODY)
                        .color(tone("text-text-base"))
                        .grow(1.)
                        .min_w(0.)
                        .wrap_anywhere(),
                ),
        );
    }
    if data["metadataTruncated"] == true {
        out = out.child(small(
            "Metadata preview is limited to the first 120 entries.",
        ));
    }

    out = out.child(heading("Tensor descriptors"));
    out = out.child(
        row()
            .w_full()
            .gap(12.)
            .padding(6.)
            .child(small("Name").grow(1.))
            .child(small("Shape").w(190.))
            .child(small("Type").w(110.))
            .child(small("Data offset").w(110.)),
    );
    if tensors.is_empty() {
        out = out.child(small("No tensor descriptors were found."));
    }
    for tensor in tensors {
        let shape = tensor["shape"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|value| value.to_string())
                    .collect::<Vec<_>>()
                    .join(" × ")
            })
            .unwrap_or_default();
        out = out.child(
            row()
                .w_full()
                .gap(12.)
                .padding(6.)
                .border_sides([0., 0., 1., 0.], tone("border-border-muted"))
                .child(
                    text(tensor["name"].as_str().unwrap_or("").to_owned())
                        .font(LABEL)
                        .color(tone("text-text-base"))
                        .w_full()
                        .grow(1.)
                        .shrink()
                        .min_w(0.)
                        .truncate(),
                )
                .child(small(&shape).w(190.).truncate())
                .child(small(tensor["type"].as_str().unwrap_or("unknown")).w(110.))
                .child(small(&format!("{} B", tensor["offset"].as_u64().unwrap_or(0))).w(110.)),
        );
    }
    if data["tensorsTruncated"] == true {
        out = out.child(small(
            "Tensor preview is limited to the first 160 descriptors.",
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn file_sizes_use_binary_units() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1024 * 1024), "1.0 MiB");
    }
}
