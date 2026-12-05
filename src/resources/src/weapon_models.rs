// Lazy disk-backed weapon models (zero bytes embedded in the binary).
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

fn pack_path() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join("weapon_models.bin");
            if beside.is_file() {
                return Some(beside);
            }
        }
    }
    let mut candidates = Vec::with_capacity(3);
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local)
                .join("yandere")
                .join("assets")
                .join("weapon_models.bin"),
        );
    }
    candidates.push(
        std::env::temp_dir()
            .join("yandere")
            .join("assets")
            .join("weapon_models.bin"),
    );
    #[cfg(test)]
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/weapon_models.bin"));
    candidates.into_iter().find(|p| p.is_file())
}
pub const INDEX: &[(i16, bool, usize, usize)] = &[
    (1, false, 0, 1852996),
    (1, true, 1852996, 1110136),
    (2, false, 2963132, 2839338),
    (2, true, 5802470, 2211442),
    (3, false, 8013912, 2186137),
    (3, true, 10200049, 1748878),
    (4, false, 11948927, 1895554),
    (4, true, 13844481, 994268),
    (7, false, 14838749, 2550494),
    (7, true, 17389243, 1962179),
    (8, false, 19351422, 2812312),
    (8, true, 22163734, 1943993),
    (9, false, 24107727, 2868551),
    (9, true, 26976278, 1801307),
    (10, false, 28777585, 2410357),
    (10, true, 31187942, 1994851),
    (11, false, 33182793, 3103232),
    (11, true, 36286025, 1583146),
    (13, false, 37869171, 3070353),
    (13, true, 40939524, 1268226),
    (14, false, 42207750, 3941832),
    (14, true, 46149582, 3630973),
    (16, false, 49780555, 2564939),
    (16, true, 52345494, 2107581),
    (17, false, 54453075, 2008588),
    (17, true, 56461663, 1394143),
    (19, false, 57855806, 2232002),
    (19, true, 60087808, 1862166),
    (23, false, 61949974, 2495324),
    (23, true, 64445298, 2179331),
    (24, false, 66624629, 2578520),
    (24, true, 69203149, 1371492),
    (25, false, 70574641, 2288079),
    (25, true, 72862720, 3270833),
    (26, false, 76133553, 2184626),
    (26, true, 78318179, 1816349),
    (27, false, 80134528, 1946116),
    (27, true, 82080644, 1617972),
    (28, false, 83698616, 3789713),
    (28, true, 87488329, 3758460),
    (29, false, 91246789, 1890539),
    (29, true, 93137328, 2011508),
    (30, false, 95148836, 1926246),
    (30, true, 97075082, 1370084),
    (32, false, 98445166, 1728304),
    (32, true, 100173470, 1624779),
    (33, false, 101798249, 2504883),
    (33, true, 104303132, 2004573),
    (34, false, 106307705, 2266798),
    (34, true, 108574503, 1754470),
    (35, false, 110328973, 2193753),
    (35, true, 112522726, 2070593),
    (36, false, 114593319, 1719273),
    (36, true, 116312592, 1258918),
    (38, false, 117571510, 3481487),
    (38, true, 121052997, 1099561),
    (39, false, 122152558, 3563794),
    (39, true, 125716352, 1725571),
    (40, false, 127441923, 3290180),
    (40, true, 130732103, 3028719),
    (60, false, 133760822, 2434021),
    (60, true, 136194843, 1698617),
    (61, false, 137893460, 1715602),
    (61, true, 139609062, 2039199),
    (63, false, 141648261, 2007349),
    (63, true, 143655610, 1963564),
    (64, false, 145619174, 2245058),
    (64, true, 147864232, 3297677),
    (500, false, 151161909, 1581964),
    (500, true, 151161909, 1581964),
    (507, false, 152743873, 1537175),
    (507, true, 152743873, 1537175),
    (508, false, 154281048, 1793381),
    (508, true, 154281048, 1793381),
    (515, false, 156074429, 1317872),
    (515, true, 156074429, 1317872),
    (523, false, 157392301, 1455456),
    (523, true, 157392301, 1455456),
    (525, false, 158847757, 1298411),
    (525, true, 158847757, 1298411),
    (5030, false, 160146168, 314584),
    (5030, true, 160146168, 314584),
    (5031, false, 160460752, 209272),
    (5031, true, 160460752, 209272),
    (5033, false, 160670024, 394432),
    (5033, true, 160670024, 394432),
    (5034, false, 161064456, 494456),
    (5034, true, 161064456, 494456),
];
pub fn model(definition: i16, legacy: bool) -> Option<Vec<u8>> {
    let i = INDEX
        .binary_search_by_key(&(definition, legacy), |v| (v.0, v.1))
        .ok()?;
    let (_, _, offset, length) = INDEX[i];
    let mut file = File::open(pack_path()?).ok()?;
    file.seek(SeekFrom::Start(offset as u64)).ok()?;
    let mut buf = vec![0u8; length];
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}
