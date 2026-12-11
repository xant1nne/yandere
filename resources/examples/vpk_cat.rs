use std::env;

fn main() {
    let path = env::args().nth(1).expect("usage: vpk_cat <path>");
    let archive = yandere_resources::vpk::global().expect("CS2 VPK was not found");
    if let Some(needle) = path.strip_prefix("find:") {
        for path in archive.paths_containing(needle) {
            println!("{path}");
        }
        return;
    }
    if let Some(needle) = path.strip_prefix("scan:") {
        let needle = needle.as_bytes();
        for path in archive.paths_containing(".vjs_c") {
            if archive
                .read(path)
                .is_some_and(|bytes| bytes.windows(needle.len()).any(|window| window == needle))
            {
                println!("{path}");
            }
        }
        return;
    }
    let bytes = archive
        .read(&path)
        .unwrap_or_else(|| panic!("VPK entry not found: {path}"));
    print!("{}", String::from_utf8_lossy(&bytes));
}
