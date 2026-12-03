// Config block: read-only inspection of the installed CS2 VPK; never opens a process.
const MATERIALS: [(&str, &str); 3] = [
    ("plastic", include_str!("../materials/plastic.kv3")),
    ("flat", include_str!("../materials/flat.kv3")),
    ("metallic", include_str!("../materials/metallic.kv3")),
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let archive = yandere_resources::vpk::global().ok_or("CS2 VPK not found")?;
    let core = yandere_resources::vpk::discover_cs2_vpk()
        .and_then(|path| {
            path.parent()?
                .parent()
                .map(|game| game.join("core/pak01_dir.vpk"))
        })
        .and_then(yandere_resources::vpk::VpkArchive::open);
    for (name, source) in MATERIALS {
        let mut references = 0;
        for part in source.split("resource:\"").skip(1) {
            let reference = part.split('"').next().ok_or("unterminated resource")?;
            let path = format!("{reference}_c");
            let bytes = archive
                .read(&path)
                .or_else(|| core.as_ref().and_then(|archive| archive.read(&path)))
                .ok_or_else(|| format!("missing {path}"))?;
            let Some(image) = yandere_resources::vtex::decode_vtex_c(&bytes) else {
                println!("{name}: {path} exists ({} bytes); use Source2Viewer-CLI for this texture format", bytes.len());
                references += 1;
                continue;
            };
            let mut minimum = [u8::MAX; 4];
            let mut maximum = [0u8; 4];
            for pixel in image.rgba.as_chunks::<4>().0 {
                for channel in 0..4 {
                    minimum[channel] = minimum[channel].min(pixel[channel]);
                    maximum[channel] = maximum[channel].max(pixel[channel]);
                }
            }
            println!(
                "{name}: {path} {}x{} min={minimum:?} max={maximum:?}",
                image.width, image.height
            );
            if (reference.contains("default_mask") || reference.contains("primary_white"))
                && (minimum[..3] != [255; 3] || maximum[..3] != [255; 3])
            {
                return Err(format!("{name}: tint base must be white").into());
            }
            references += 1;
        }
        if references == 0 {
            return Err(format!("{name}: no resource references").into());
        }
    }
    Ok(())
}
