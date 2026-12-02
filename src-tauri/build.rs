use std::path::Path;

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_bool_str(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// OS-seeded randomness without extra build deps (RandomState keys come from the OS RNG).
fn random_bytes(n: usize) -> Vec<u8> {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = Vec::with_capacity(n + 8);
    let mut ctr: u64 = 0;
    while out.len() < n {
        let mut h = RandomState::new().build_hasher();
        h.write_u64(ctr);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        out.extend_from_slice(&h.finish().to_le_bytes());
        ctr += 1;
    }
    out.truncate(n);
    out
}

const CHACHA_SRC: &str = include_str!("build_chacha.rs");
include!("build_chacha.rs");

struct Sealed {
    share_a: Vec<u8>,
    share_b_rev: Vec<u8>,
    share_c_rot: Vec<u8>,
    rot: usize,
    nonce: Vec<u8>,
    ct: Vec<u8>,
    check: u64,
}

fn check_hash(salt: &[u8], data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in salt.iter().chain(data) {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// key = A ^ B ^ C (three shares stored in different shapes); ciphertext = ChaCha20(key, nonce) ^ plain.
fn seal(plain: &str, salt: &[u8]) -> Sealed {
    if plain.is_empty() {
        return Sealed { share_a: vec![], share_b_rev: vec![], share_c_rot: vec![], rot: 0, nonce: vec![], ct: vec![], check: 0 };
    }
    let key = random_bytes(32);
    let a = random_bytes(32);
    let b = random_bytes(32);
    let c: Vec<u8> = (0..32).map(|i| key[i] ^ a[i] ^ b[i]).collect();
    let rot = (random_bytes(1)[0] as usize % 31) + 1;
    let mut c_rot = c.clone();
    c_rot.rotate_left(rot);
    let mut b_rev = b.clone();
    b_rev.reverse();
    let nonce = random_bytes(12);
    let mut ct = plain.as_bytes().to_vec();
    let k: [u8; 32] = key.try_into().unwrap();
    let n: [u8; 12] = nonce.clone().try_into().unwrap();
    chacha_xor(&k, &n, &mut ct);
    Sealed { share_a: a, share_b_rev: b_rev, share_c_rot: c_rot, rot, nonce, ct, check: check_hash(salt, plain.as_bytes()) }
}

fn emit(name: &str, s: &Sealed) -> String {
    format!(
        "#[used] static {name}_A: [u8; {la}] = {a:?};\n#[used] static {name}_N: [u8; {ln}] = {n:?};\n#[used] static {name}_CT: [u8; {lc}] = {ct:?};\n#[used] static {name}_B: [u8; {lb}] = {b:?};\nconst {name}_ROT: usize = {rot};\nconst {name}_CHK: u64 = {chk:#018x};\n#[used] static {name}_C: [u8; {lcc}] = {c:?};\n",
        la = s.share_a.len(), a = s.share_a,
        ln = s.nonce.len(), n = s.nonce,
        lc = s.ct.len(), ct = s.ct,
        lb = s.share_b_rev.len(), b = s.share_b_rev,
        rot = s.rot, chk = s.check,
        lcc = s.share_c_rot.len(), c = s.share_c_rot,
    )
}

fn generate_embedded_keys() {
    println!("cargo:rerun-if-changed=admin_keys.json");
    println!("cargo:rerun-if-changed=build_chacha.rs");
    println!("cargo:rerun-if-env-changed=GOYA_LOCK_KEYS");
    println!("cargo:rerun-if-env-changed=GOYA_OPENAI_API_KEY");
    println!("cargo:rerun-if-env-changed=GOYA_OPENROUTER_API_KEY");
    println!("cargo:rerun-if-env-changed=GOYA_DEFAULT_PROVIDER");

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let cfg_path = Path::new(&manifest_dir).join("admin_keys.json");

    let mut json_lock: Option<bool> = None;
    let mut json_default_provider: Option<String> = None;
    let mut openai_key = String::new();
    let mut openrouter_key = String::new();

    if let Ok(raw) = std::fs::read_to_string(&cfg_path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            json_lock = v.get("lock_keys").and_then(|x| x.as_bool());
            json_default_provider = v
                .get("default_provider")
                .and_then(|x| x.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(k) = v.get("openai_api_key").and_then(|x| x.as_str()) {
                openai_key = k.trim().to_string();
            }
            if let Some(k) = v.get("openrouter_api_key").and_then(|x| x.as_str()) {
                openrouter_key = k.trim().to_string();
            }
        }
    }

    // Environment variables override admin_keys.json (useful for GitHub Actions Secrets / CLI builds)
    if let Some(k) = env_non_empty("GOYA_OPENAI_API_KEY") {
        openai_key = k;
    }
    if let Some(k) = env_non_empty("GOYA_OPENROUTER_API_KEY") {
        openrouter_key = k;
    }

    let env_lock = env_non_empty("GOYA_LOCK_KEYS").and_then(|s| parse_bool_str(&s));
    let keys_locked = env_lock
        .or(json_lock)
        .unwrap_or(!openai_key.is_empty() || !openrouter_key.is_empty());

    // Never embed keys from admin_keys.json when building an explicit unlocked/admin build.
    if env_lock == Some(false) {
        openai_key.clear();
        openrouter_key.clear();
    }

    let explicit_provider = env_non_empty("GOYA_DEFAULT_PROVIDER").or(json_default_provider);
    let default_provider = match explicit_provider.as_deref() {
        Some("openai") => "openai",
        Some("openrouter") => "openrouter",
        Some("local") => "local",
        _ => {
            if !openrouter_key.is_empty() && openai_key.is_empty() {
                "openrouter"
            } else {
                "openai"
            }
        }
    };

    let salt = random_bytes(16);
    let sealed_openai = seal(&openai_key, &salt);
    let sealed_openrouter = seal(&openrouter_key, &salt);
    openai_key.clear();
    openrouter_key.clear();

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    let out_path = Path::new(&out_dir).join("embedded_keys.rs");
    let code = format!(
        r#"// Auto-generated by build.rs — do not edit manually. Fresh random keys every build.
pub const KEYS_LOCKED: bool = {keys_locked};
pub const DEFAULT_PROVIDER: &str = {default_provider:?};
#[used] static CHK_SALT: [u8; 16] = {salt:?};
{ka}{kb}
{CHACHA_SRC}

#[inline(never)]
fn open(a: &[u8], b_rev: &[u8], c_rot: &[u8], rot: usize, nonce: &[u8], ct: &[u8], chk: u64) -> Option<String> {{
    if ct.is_empty() || a.len() != 32 || nonce.len() != 12 {{
        return None;
    }}
    let mut c = c_rot.to_vec();
    c.rotate_right(rot);
    let mut key = [0u8; 32];
    for i in 0..32 {{
        key[i] = std::hint::black_box(a[i]) ^ b_rev[31 - i] ^ c[i];
    }}
    let mut n = [0u8; 12];
    n.copy_from_slice(nonce);
    let mut buf = ct.to_vec();
    chacha_xor(&key, &n, &mut buf);
    crate::secrets::wipe(&mut key);
    crate::secrets::wipe(&mut c);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &x in CHK_SALT.iter().chain(buf.iter()) {{
        h ^= x as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }}
    if h != chk {{
        crate::secrets::wipe(&mut buf);
        return None;
    }}
    String::from_utf8(buf).ok().filter(|s| !s.is_empty())
}}

pub fn get_embedded(name: &str) -> Option<String> {{
    if crate::secrets::hostile_environment() {{
        return None;
    }}
    match name {{
        "openai" => open(&OA_A, &OA_B, &OA_C, OA_ROT, &OA_N, &OA_CT, OA_CHK),
        "openrouter" => open(&OR_A, &OR_B, &OR_C, OR_ROT, &OR_N, &OR_CT, OR_CHK),
        _ => None,
    }}
}}
"#,
        ka = emit("OA", &sealed_openai),
        kb = emit("OR", &sealed_openrouter),
    );
    std::fs::write(&out_path, code).expect("write embedded_keys.rs");
}

fn main() {
    generate_embedded_keys();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-lib=framework=AVFoundation");
    }
    tauri_build::build()
}
