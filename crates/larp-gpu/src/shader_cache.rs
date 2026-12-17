//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content, by the translator
//! that translated it (the BLAKE3 of its sources and settings, [`build`]),
//! and by the rules by hash that apply to the container's program
//! (`larp_shader::emit::rules_for`), so a changed translator never serves
//! an old translation, one that did not change keeps its translations
//! through a rebuild, and a rule by hash edited, added or removed translates
//! again only the programs it applies to. Entries go through
//! `larp-pipeline`'s content-addressed cache, which writes them
//! atomically; an entry that does not read back is translated again.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too (entries of older builds
//! are ignored anyway).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use larp_pipeline::cert::{Armed, Cert, CertError, CertLookup, FLAG_QUAD_MASK};
use larp_pipeline::{Cache, CacheKey, Converter};
use larp_shader::emit::{HostShader, PromoCbv, StaticSampler, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

/// Sidecar file beside the shader cache listing pixel shader hashes learned from prior
/// AMD device removals (`larp_shader::emit::set_learned_no_live_quads`), one 16-hex hash per line.
const LEARNED_NO_LIVE_QUADS_FILE: &str = "no-live-quads-learned.txt";

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    let learned_path = dir.join(LEARNED_NO_LIVE_QUADS_FILE);
    let learned: Vec<u64> = std::fs::read_to_string(&learned_path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            (trimmed.len() == 16)
                .then(|| u64::from_str_radix(trimmed, 16).ok())
                .flatten()
        })
        .collect();
    if !learned.is_empty() {
        tracing::info!(
            programs = %learned.iter().map(|h| format!("{h:016x}")).collect::<Vec<_>>().join(","),
            "shader translation: pixel programs an earlier run removed the device at leave at the kill (AMD, {LEARNED_NO_LIVE_QUADS_FILE})"
        );
    }
    larp_shader::emit::set_learned_no_live_quads(learned);
    let _ = CERT_DIR.set(dir.clone());
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "shader cache: cannot be opened, every shader is translated afresh"),
    }
}

/// Fails unless the shader cache keeps a packfile this process owns and writes, so every
/// translation it makes reaches the packfile a snapshot is exported from.
pub fn require_writable_packfile() -> Result<(), String> {
    writable_packfile(CACHE.get()).map(|_| ())
}

/// Writes a standalone copy of the shader cache's packfile into `dst`, holding every
/// translation made or queued so far.
pub fn export_packfile_snapshot(dst: &std::path::Path) -> Result<(), String> {
    export_snapshot_of(CACHE.get(), dst)
}

fn writable_packfile(cache: Option<&Cache>) -> Result<&std::sync::Arc<larp_pipeline::PackfileStore>, String> {
    let pack = cache
        .and_then(Cache::packfile)
        .ok_or("the shader cache keeps no packfile")?;
    if pack.is_read_only() {
        return Err(read_only_packfile(pack.root(), pack.open_stats().unlink_failed));
    }
    Ok(pack)
}

fn read_only_packfile(root: &std::path::Path, unlink_failed: bool) -> String {
    let why = if unlink_failed {
        "kept a merged shard it could not remove, so it opened read-only"
    } else {
        "is held by another process"
    };
    format!("the shader packfile in {} {why}, so translations made here would not reach it", root.display())
}

fn export_snapshot_of(cache: Option<&Cache>, dst: &std::path::Path) -> Result<(), String> {
    writable_packfile(cache)?
        .export_snapshot_to(dst)
        .map_err(|e| format!("{e:#}"))
}

fn program_flags(container: &[u8]) -> u8 {
    u8::from(larp_shader::emit::differs_by_diagnostics(container))
        | (u8::from(larp_shader::emit::learned_no_live_quads_takes(container)) << 1)
}

pub(crate) fn program_inputs(container: &[u8]) -> [u8; 32] {
    let _ = crate::pipeline::cs_canon::cs_bank0();
    program_inputs_of(program_flags(container), &larp_shader::emit::rules_for(container), container)
}

fn program_inputs_of(flags: u8, rules: &[u8; 32], container: &[u8]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&[flags]);
    hash.update(rules);
    hash.update(container);
    *hash.finalize().as_bytes()
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

const BUILD_DOMAIN: &[u8] = b"larp-shader-cache-build-v1";
const HOST_PROFILE_DOMAIN: &[u8] = b"larp-shader-cache-host-profile-v1";
const CERT_FILE: &str = "translations.viccert";
const QUAD_MASK_ID: &str = "shader-quad-mask.dxil";

static CERT: OnceLock<Option<Armed>> = OnceLock::new();
static CERT_DIR: OnceLock<PathBuf> = OnceLock::new();

fn self_digest() -> [u8; 32] {
    *blake3::hash(include_bytes!(concat!(env!("OUT_DIR"), "/shader_cache.normalized"))).as_bytes()
}

pub(crate) fn build() -> &'static [u8; 32] {
    static BUILD: OnceLock<[u8; 32]> = OnceLock::new();
    BUILD.get_or_init(|| {
        // Resolve HDR join settings and device capabilities before capturing any host-dependent inputs.
        let _ = crate::hdr::hdr_enabled();
        let _ = crate::host::host();
        assert!(larp_shader::emit::sites::host_rt_initialized());
        build_digest(&larp_shader::TRANSLATOR_DIGEST, &self_digest(), host_profile())
    })
}

fn build_digest(translator: &[u8; 32], self_digest: &[u8; 32], host_profile: &[u8; 32]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&(BUILD_DOMAIN.len() as u64).to_le_bytes());
    hash.update(BUILD_DOMAIN);
    hash.update(translator);
    hash.update(self_digest);
    hash.update(host_profile);
    *hash.finalize().as_bytes()
}

fn host_profile() -> &'static [u8; 32] {
    static PROFILE: OnceLock<[u8; 32]> = OnceLock::new();
    PROFILE.get_or_init(|| {
        let limit = larp_shader::emit::loop_limit();
        if limit != larp_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::info!(
                limit,
                "LARP_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let mut hash = blake3::Hasher::new();
        hash.update(&(HOST_PROFILE_DOMAIN.len() as u64).to_le_bytes());
        hash.update(HOST_PROFILE_DOMAIN);
        // Epoch-2 shader cache salt: separates native 16-bit MS/PS + bit-29..30 packed_shifts + Stage B/C blobs from Epoch-1/LC2.
        hash.update(b"epoch3-w32-d2s3-v1");
        let bank0 = crate::pipeline::cs_canon::cs_bank0();
        hash.update(&[u8::from(bank0.s23()), u8::from(bank0.single_root())]);
        hash.update(&limit.to_le_bytes());
        // So are the view heap's null slot (it differs by host GPU) and the
        // null slot that ends the title's slots there (it follows from the
        // host's own regions, `descriptor/host.rs`): a translation cached
        // with another clamp must not be served.
        crate::descriptor::host::probe_view_limit();
        hash.update(&larp_shader::emit::view_heap_limit().to_le_bytes());
        hash.update(&larp_shader::emit::view_title_limit().to_le_bytes());
        // And whether the host runs waves of 32 (wave64 programs are made
        // for them then): known once the host is made, as it is now.
        hash.update(&[u8::from(larp_shader::emit::host_uses_wave32())]);
        // And whether the host is NVIDIA's (USER_ZERO #2811), AMD's (max/min & RTZ f16),
        // or supports SM 6.2 native 16-bit shader ops.
        hash.update(&[
            u8::from(larp_shader::emit::host_nvidia()),
            u8::from(larp_shader::emit::host_is_amd()),
            u8::from(larp_shader::emit::host_native_16bit()),
            u8::from(larp_shader::emit::heap_first_lane()),
            u8::from(larp_shader::emit::bvh_fences_enabled()),
        ]);
        // So are the switches a translation reads: without them here a
        // run with a translator switch set is served the translations an
        // earlier run of the same executable cached with the switch unset.
        hash_switches(&mut hash, |name| std::env::var_os(name));
        // Active `LARP_NO_LIVE_QUADS` selection for this host (None on NVIDIA when unset).
        if let Some(value) = larp_shader::emit::no_live_quads_key() {
            hash.update(b"LARP_NO_LIVE_QUADS=");
            hash.update(value.as_bytes());
            hash.update(&[0]);
        }
        // And which clean-up passes ran over the translated code.
        hash.update(&larp_shader::emit::shader_opt().to_le_bytes());
        hash.update(&[u8::from(larp_shader::emit::sink_lca())]);
        // Epoch 2 cache salt + native 16-bit inter-stage IO isolation so stale
        // 32-bit PS blobs can never mix with 16-bit MS/PS blobs.
        hash.update(b"crown-epoch2-stageb-v1");
        hash.update(&larp_shader::emit::host_float_bits().to_le_bytes());
        hash.update(&[
            u8::from(larp_shader::emit::mesh_f16_intrinsic_sram_enabled()),
            u8::from(larp_shader::emit::mesh_fp16_io_enabled()),
            u8::from(larp_shader::emit::load_vectorize_align_enabled()),
            u8::from(larp_shader::emit::w5_e2_lds_preload_enabled()),
            u8::from(larp_shader::emit::rayquery_dead_lds_enabled()),
            u8::from(larp_shader::emit::w14_mesh_workgroup_fold_enabled()),
            u8::from(larp_shader::emit::w14_mesh_workgroup_fold_v2_enabled()),
            u8::from(larp_shader::emit::w14_finite_legacy_mul_enabled()),
        ]);
        *hash.finalize().as_bytes()
    })
}

/// Arms the translation certificate at `cert_path` for the records under `cache_dir`: a lookup it
/// lists for `current_build` and `host_profile_digest` is served from the older build's record
/// once that record's payload matches the certified hash. Returns the entries armed.
pub fn apply_cert_if_present(
    cache_dir: &Path,
    cert_path: &Path,
    current_build: &[u8; 32],
    host_profile_digest: &[u8; 32],
) -> usize {
    let armed = CERT.get_or_init(|| arm_cert(cache_dir, cert_path, current_build, host_profile_digest));
    armed.as_ref().map_or(0, Armed::len)
}

fn arm_cert(cache_dir: &Path, cert_path: &Path, current_build: &[u8; 32], host_profile_digest: &[u8; 32]) -> Option<Armed> {
    if !cache_dir.is_dir() {
        return None;
    }
    let cert = match Cert::read(cert_path) {
        Ok(cert) => cert,
        Err(CertError::Io(_)) => return None,
        Err(e) => {
            tracing::warn!(path = %cert_path.display(), error = %e, "shader cache: translation certificate refused");
            return None;
        }
    };
    let armed = cert.arm(current_build, host_profile_digest);
    match &armed {
        Some(a) => tracing::info!(path = %cert_path.display(), entries = a.len(), "shader cache: translation certificate armed"),
        None => tracing::info!(path = %cert_path.display(), "shader cache: translation certificate is for another build or host"),
    }
    armed
}

fn armed_cert() -> Option<&'static Armed> {
    CERT.get_or_init(|| {
        let cache_dir = CERT_DIR.get()?;
        let beside_exe = std::env::current_exe().ok()?.parent()?.join(CERT_FILE);
        let path = [beside_exe, cache_dir.join(CERT_FILE)].into_iter().find(|p| p.is_file())?;
        arm_cert(cache_dir, &path, build(), host_profile())
    })
    .as_ref()
}

fn hash_switches(hash: &mut blake3::Hasher, var: impl Fn(&str) -> Option<std::ffi::OsString>) {
    for (name, value) in larp_shader::switch_values(&var) {
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update(&(value.len() as u64).to_le_bytes());
        hash.update(&value);
    }
    let dense = larp_shader::emit::dense_user_data_in(var("LARP_SHADER_DENSE_USER_DATA").as_deref());
    hash.update(b"LARP_SHADER_DENSE_USER_DATA=");
    hash.update(&[u8::from(dense)]);
}

fn rekeyed(
    armed: &Armed,
    converter: &dyn Converter,
    input: &[u8],
    key: &CacheKey,
    read: impl FnOnce(&CacheKey) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    let (build, rest) = input.split_first_chunk::<32>()?;
    let ([wave32, flags], rest) = rest.split_first_chunk::<2>()?;
    let (rules, container) = rest.split_first_chunk::<32>()?;
    if *build != armed.new_build {
        return None;
    }
    let quad = if converter.id() == QUAD_MASK_ID { FLAG_QUAD_MASK } else { 0 };
    let entry = armed.find(&CertLookup {
        container_blake3: *blake3::hash(container).as_bytes(),
        wave32: *wave32,
        flags: *flags | quad,
        rules_new: *rules,
    })?;
    let old_input = [&armed.old_build[..], &[*wave32, *flags], &entry.rules_old[..], container].concat();
    let old_key = CacheKey::new(converter, &old_input);
    let record = read(&old_key)?;
    let payload = checked_payload(&old_key, &record)?;
    (entry.certifies(payload) && decode(payload).is_some())
        .then(|| [&record_tag(key, payload).as_bytes()[..], payload].concat())
}

/// Exact record selected at translation time, including thread-local
/// translation settings already reflected in its key. Reading never translates.
pub(crate) struct CacheEntry {
    stored: Stored,
    key: CacheKey,
    len: usize,
}

enum Stored {
    Cache(Cache),
    #[cfg(test)]
    File(PathBuf),
}

impl CacheEntry {
    #[cfg(test)]
    pub(crate) fn test_damage(&self, with: Option<&[u8]>) {
        match (&self.stored, with) {
            (Stored::File(path), Some(bytes)) => std::fs::write(path, bytes).unwrap(),
            (Stored::File(path), None) => std::fs::remove_file(path).unwrap(),
            (Stored::Cache(cache), with) => {
                cache.remove(&self.key);
                match (with, cache.packfile()) {
                    (Some(bytes), Some(pack)) => pack.put(*self.key.as_bytes(), bytes.to_vec()).unwrap(),
                    (Some(bytes), None) => std::fs::write(cache.path_for(&self.key), bytes).unwrap(),
                    (None, _) => {}
                }
            }
        }
    }

    fn record(&self) -> Option<Vec<u8>> {
        match &self.stored {
            Stored::Cache(cache) => cache.get_bytes(&self.key),
            #[cfg(test)]
            Stored::File(path) => {
                use std::io::Read;
                let file = std::fs::File::open(path).ok()?;
                let mut record = Vec::with_capacity(self.len);
                file.take(self.len as u64 + 1).read_to_end(&mut record).ok()?;
                Some(record)
            }
        }
    }

    pub(crate) fn read_dxil(&self) -> Option<Vec<u8>> {
        let record = self.record()?;
        if record.len() != self.len {
            return None;
        }
        let payload = checked_payload(&self.key, &record)?;
        // VSH4 starts with its magic, stage, and a length-prefixed DXIL block.
        if !payload.starts_with(MAGIC) {
            return None;
        }
        let len = u32::from_le_bytes(payload.get(8..12)?.try_into().ok()?) as usize;
        Some(payload.get(12..)?.get(..len)?.to_vec())
    }

    #[cfg(test)]
    pub(crate) fn for_test(path: PathBuf, dxil: &[u8]) -> Self {
        let converter = Translate {
            id: "shed-test.dxil",
            translate: |_: &[u8]| -> Result<HostShader, String> { unreachable!() },
            ran: AtomicBool::new(false),
            certified: None,
        };
        let key = CacheKey::new(&converter, dxil);
        let mut payload = MAGIC.to_vec();
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&(dxil.len() as u32).to_le_bytes());
        payload.extend_from_slice(dxil);
        let record = [&record_tag(&key, &payload).as_bytes()[..], &payload].concat();
        std::fs::write(&path, &record).unwrap();
        Self { stored: Stored::File(path), key, len: record.len() }
    }
}

type Translation = (HostShader, Option<CacheEntry>);

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<Translation, String> {
    let translate = |c: &[u8]| larp_shader::emit::translate(c).map_err(|e| e.to_string());
    translation(container, "shader.dxil", translate)
}

/// The quad mask variant of a pixel program's translation
/// (`larp_shader::emit::translate_quad_masked`), from the cache when there
/// is one: an entry of its own, beside the program's translation.
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<Translation, String> {
    let translate = |c: &[u8]| larp_shader::emit::translate_quad_masked(c).map_err(|e| e.to_string());
    translation(container, "shader-quad-mask.dxil", translate)
}

fn translation(
    container: &[u8],
    id: &'static str,
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<Translation, String> {
    match CACHE.get() {
        Some(cache) => cached(
            cache,
            id,
            build(),
            larp_shader::emit::host_uses_wave32(),
            program_flags(container),
            &larp_shader::emit::rules_for(container),
            container,
            translate,
            &armed_cert,
        ),
        None => translate(container).map(|shader| (shader, None)),
    }
}

/// The cache entry's converter: the build, host wave mode, diagnostics mark,
/// rules and container in ([`KEYED`] bytes before the container), the encoded
/// translation out. `ran` tells a miss from a hit.
struct Translate<'c, F> {
    /// The converter's name: the translation or its quad mask variant.
    id: &'static str,
    translate: F,
    ran: AtomicBool,
    certified: Option<Certified<'c>>,
}

#[derive(Clone, Copy)]
struct Certified<'c> {
    cache: &'c Cache,
    armed: &'c (dyn Fn() -> Option<&'static Armed> + Sync),
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<'_, F> {
    fn id(&self) -> &'static str {
        self.id
    }
    fn version(&self) -> u32 {
        // Version 4 adds store provenance to the tagged translation record.
        4
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        let key = CacheKey::new(self, input);
        let certified = self.certified.and_then(|certified| {
            let armed = (certified.armed)()?;
            rekeyed(armed, self, input, &key, |old| certified.cache.get_bytes(old))
        });
        if let Some(record) = certified {
            return Ok(record);
        }
        self.ran.store(true, Ordering::Relaxed);
        let shader = (self.translate)(&input[KEYED..]).map_err(anyhow::Error::msg)?;
        let _zone = larp_tracy::zone!("shader cache: encode");
        Ok(seal(&key, &shader))
    }
}

/// The key's bytes before the container: the build, the host wave mode, the
/// diagnostics mark and the rules.
const KEYED: usize = 32 + 1 + 1 + 32;

/// `diagnostics`: whether this build's translation of the container is one a
/// build without the diagnostics feature does not make
/// (`larp_shader::emit::differs_by_diagnostics`). Only those entries are
/// kept apart: every other translation is the same in both builds, which
/// share them. `rules`: the digest of the rules by hash that apply to the
/// container's program (`larp_shader::emit::rules_for`).
fn cached(
    cache: &Cache,
    id: &'static str,
    build: &[u8; 32],
    wave32: bool,
    program_flags: u8,
    rules: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
    armed: &(dyn Fn() -> Option<&'static Armed> + Sync),
) -> Result<Translation, String> {
    let single_root = larp_shader::emit::cs_single_root_enabled();
    let gfx_title = larp_shader::emit::gfx_static_sampler_root_enabled();
    let input = [&build[..], &[u8::from(wave32)], &[program_flags], &rules[..], container].concat();
    debug_assert_eq!(input.len(), KEYED + container.len());
    let converter = Translate {
        id,
        translate,
        ran: AtomicBool::new(false),
        certified: Some(Certified { cache, armed }),
    };
    let key = CacheKey::new(&converter, &input);
    for _ in 0..2 {
        let record = cache
            .get_or_convert_bytes(&converter, &input)
            .map_err(|e| format!("{e:#}"))?;
        let read = {
            let _zone = larp_tracy::zone!("shader cache: read");
            unseal(&key, &record).filter(|shader| numbered_for_lookup(shader, single_root, gfx_title))
        };
        if let Some(shader) = read {
            let (counter, what) = if converter.ran.load(Ordering::Relaxed) {
                (&MISSES, "translated and cached")
            } else {
                (&HITS, "from the cache")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::trace!(key = %key.to_hex(), "shader cache: {what}");
            let entry = CacheEntry { stored: Stored::Cache(cache.clone()), key, len: record.len() };
            return Ok((shader, Some(entry)));
        }
        tracing::debug!(key = %key.to_hex(), "shader cache: entry unreadable, translated again");
        cache.remove(&key);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    (converter.translate)(container).map(|shader| (shader, None))
}

fn numbered_for_lookup(shader: &HostShader, single_root: bool, gfx_title: bool) -> bool {
    let title_samplers = if shader.stage == HwStage::Cs { single_root } else { gfx_title };
    let title_numbers_apply = shader.static_samplers.iter().all(|s| s.title_index().is_some());
    if shader.global_sampler_regs {
        title_samplers
    } else {
        !title_samplers || shader.static_samplers.is_empty() || !title_numbers_apply
    }
}

fn numbered_as_its_dxil(shader: &HostShader) -> bool {
    let expected = shader.declared_samplers().into_iter().map(|(reg, _)| reg);
    crate::shader_replace::sampler_registers(&shader.dxil).is_some_and(|declared| expected.eq(declared))
}

const RECORD_TAG_DOMAIN: &[u8] = b"larp-shader-cache-record-v1";

fn record_tag(key: &CacheKey, payload: &[u8]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(&(RECORD_TAG_DOMAIN.len() as u64).to_le_bytes());
    hash.update(RECORD_TAG_DOMAIN);
    let hex = key.to_hex();
    hash.update(&(hex.len() as u64).to_le_bytes());
    hash.update(hex.as_bytes());
    hash.update(&(payload.len() as u64).to_le_bytes());
    hash.update(payload);
    hash.finalize()
}

fn seal(key: &CacheKey, shader: &HostShader) -> Vec<u8> {
    let payload = encode(shader);
    [&record_tag(key, &payload).as_bytes()[..], &payload].concat()
}

fn checked_payload<'a>(key: &CacheKey, record: &'a [u8]) -> Option<&'a [u8]> {
    let (tag, payload) = record.split_first_chunk::<{ blake3::OUT_LEN }>()?;
    (record_tag(key, payload) == *tag).then_some(payload)
}

fn unseal(key: &CacheKey, record: &[u8]) -> Option<HostShader> {
    decode(checked_payload(key, record)?)
}

const MAGIC: &[u8; 4] = b"VSH4";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists.
fn encode(s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword, u.sparse] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.half_accesses);
    for n in s.lds_meetings {
        word(&mut out, n);
    }
    word(&mut out, s.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &s.constant_reads {
        for value in [u32::from(slot), dword, end, computed] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.slot_views.len() as u32);
    for &(slot, entry) in &s.slot_views {
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    word(&mut out, s.flat_tables.len() as u32);
    for &(slot, min_entries) in &s.flat_tables {
        word(&mut out, u32::from(slot));
        word(&mut out, min_entries);
    }
    word(&mut out, s.promo_cbvs.len() as u32);
    for c in &s.promo_cbvs {
        word(&mut out, u32::from(c.reg));
        word(&mut out, u32::from(c.table_slot));
        word(&mut out, u32::from(c.entry_idx));
        word(&mut out, c.max_bytes);
    }
    word(&mut out, u32::from(s.global_sampler_regs));
    let stores = &s.store_provenance;
    word(&mut out, u32::from(stores.store_flags));
    word(&mut out, u32::from(stores.accesses_resources));
    word(&mut out, stores.written_table_uavs.len() as u32);
    for &(slot, offset, kind) in &stores.written_table_uavs {
        word(&mut out, u32::from(slot));
        word(&mut out, offset);
        word(&mut out, kind as u32);
    }
    out
}

fn decode(bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
            sparse: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let half_accesses = r.word()?;
    let lds_meetings = [r.word()?, r.word()?];
    let n = r.word()? as usize;
    let mut constant_reads = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        constant_reads.push((u8::try_from(r.word()?).ok()?, r.word()?, r.word()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut slot_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        slot_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut flat_tables = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        flat_tables.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut promo_cbvs = Vec::with_capacity(n.min(16));
    for _ in 0..n {
        promo_cbvs.push(PromoCbv {
            reg: u8::try_from(r.word()?).ok()?,
            table_slot: u8::try_from(r.word()?).ok()?,
            entry_idx: u16::try_from(r.word()?).ok()?,
            max_bytes: r.word()?,
        });
    }
    let global_sampler_regs = match r.word()? {
        0 => false,
        1 if static_samplers.iter().all(|s| s.title_index().is_some()) => true,
        _ => return None,
    };
    use larp_shader::emit::{StoreKind, StoreProvenance};
    let store_flags = u16::try_from(r.word()?).ok().filter(|f| f & !StoreProvenance::ALL_FLAGS == 0)?;
    let accesses_resources = match r.word()? {
        0 if store_flags == 0 => false,
        1 => true,
        _ => return None,
    };
    let n = r.word()? as usize;
    let mut written_table_uavs = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        let slot = u8::try_from(r.word()?).ok()?;
        let offset = r.word()?;
        let (kind, flag) = match r.word()? {
            0 => (StoreKind::Buffer, StoreProvenance::STORES_FIXED_TABLE_BUF),
            1 => (StoreKind::Image, StoreProvenance::STORES_FIXED_TABLE_IMG),
            _ => return None,
        };
        let place = (slot, offset, kind);
        if store_flags & flag == 0 || written_table_uavs.last().is_some_and(|last| *last >= place) {
            return None;
        }
        written_table_uavs.push(place);
    }
    let shader = HostShader {
        store_provenance: StoreProvenance { store_flags, accesses_resources, written_table_uavs },
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        global_sampler_regs,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        half_accesses,
        lds_meetings,
        constant_reads,
        slot_views,
        flat_tables,
        promo_cbvs,
    };
    (r.0.is_empty() && numbered_as_its_dxil(&shader)).then_some(shader)
}

#[cfg(test)]
#[path = "../../larp-shader/tests/page_boundaries/dispatch.rs"]
mod page_boundary;

#[cfg(test)]
#[test]
#[ignore = "requires D3D12 with shader model 6.6"]
fn page_boundary_shader_cache_replays_dispatch() {
    use larp_shader::emit::{self, host::Host};

    let host = Host::new().expect("D3D12 host");
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("larp-shader-boundary-{}-{unique}", std::process::id()));
    let cache = Cache::open(&dir).expect("create empty shader cache");
    let lookup = |cache: &Cache, container: &[u8], translate: fn(&[u8]) -> Result<HostShader, String>| {
        let build = build();
        cached(
            cache,
            "shader.dxil",
            build,
            emit::host_uses_wave32(),
            u8::from(emit::differs_by_diagnostics(container)),
            &emit::rules_for(container),
            container,
            translate,
            &armed_cert,
        )
        .expect("load shader translation").0
    };

    let before = counts();
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |bytes| emit::translate(bytes).map_err(|e| e.to_string()))
    });
    assert_eq!(counts(), (before.0, before.1 + 1), "cold dispatch must translate");

    let cache = Cache::open(&dir).expect("reopen populated shader cache");
    page_boundary::resident_boundary_load(&host, |container| {
        lookup(&cache, container, |_| panic!("disk cache did not serve the translation"))
    });
    assert_eq!(counts(), (before.0 + 1, before.1 + 1), "warm dispatch must load from disk");
    std::fs::remove_dir_all(dir).expect("remove test shader cache");
}

#[cfg(test)]
#[test]
#[ignore = "requires a real D3D12 device with Shader Model 6.6"]
fn d3d12_shed_dxil_recreates_pso_and_matches_dispatch() {
    use larp_shader::emit::host::Host;
    const CHILD: &str = "LARP_TEST_SHED_DXIL_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "shader_cache::d3d12_shed_dxil_recreates_pso_and_matches_dispatch",
                "--include-ignored", "--nocapture"])
            .env(CHILD, "1")
            .env("LARP_SHED_DXIL", "1")
            .env_remove("LARP_WARP")
            .env("LARP_SHADER_REPLACE", "0")
            .status()
            .unwrap();
        assert!(status.success(), "D3D12 shed child exited with {status}");
        return;
    }
    crate::shader_replace::open().expect("init shader_replace");
    let host = Host::new().expect("D3D12 hardware host");
    let path = std::env::temp_dir().join(format!("larp-d3d12-shed-{}", std::process::id()));
    use_shader_cache(path.clone());
    let container = page_boundary::boundary_shader(page_boundary::Operation::GlobalLoad, 2, true);
    crate::pipeline::shed_tests::check_recreated_pipelines(&container, |shader| {
        page_boundary::resident_boundary_load(&host, |guest| {
            assert_eq!(guest, container);
            shader
        });
    });
    std::fs::remove_dir_all(path).unwrap();
}

#[cfg(test)]
fn title_numbered(stage: HwStage) -> HostShader {
    HostShader {
        stage,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: StaticSampler::title().take(1).collect(),
        global_sampler_regs: true,
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        store_provenance: Default::default(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0; 2],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        flat_tables: Vec::new(),
        promo_cbvs: Vec::new(),
    }
}

#[cfg(test)]
#[test]
fn store_provenance_survives_cache_round_trip_and_vsh3_is_rejected() {
    use larp_shader::emit::{StoreKind, StoreProvenance as Stores};

    let console = include_bytes!("../../larp-shader/tests/mesh-fp16-io/ps-fp16-pack2.bin");
    let mut shader = larp_shader::emit::translate(console).expect("cache test shader translates");
    shader.store_provenance = Stores {
        store_flags: Stores::STORES_FIXED_TABLE_BUF | Stores::STORES_FIXED_TABLE_IMG | Stores::HAS_ATOMICS,
        accesses_resources: true,
        written_table_uavs: vec![(3, 8, StoreKind::Buffer), (3, 16, StoreKind::Image)],
    };
    let mut encoded = encode(&shader);
    assert_eq!(decode(&encoded).unwrap().store_provenance, shader.store_provenance);
    encoded[..4].copy_from_slice(b"VSH0");
    assert!(decode(&encoded).is_none());
}

#[cfg(test)]
#[test]
fn title_numbered_lookups_follow_the_stage_root_switch() {
    let ps = title_numbered(HwStage::Ps);
    assert!(numbered_for_lookup(&ps, false, true));
    assert!(!numbered_for_lookup(&ps, true, false));
    let cs = title_numbered(HwStage::Cs);
    assert!(numbered_for_lookup(&cs, true, false));
    assert!(!numbered_for_lookup(&cs, false, true));
}

#[cfg(test)]
mod cert_tests {
    use super::*;
    use larp_pipeline::cert::CertEntry;

    const OLD: [u8; 32] = [1; 32];
    const NEW: [u8; 32] = [2; 32];
    const PROFILE: [u8; 32] = [3; 32];
    const RULES_OLD: [u8; 32] = [4; 32];
    const RULES_NEW: [u8; 32] = [5; 32];
    const CONTAINER: &[u8] = b"a console shader container";
    const TRANSLATED: &[u8] = include_bytes!("../../larp-shader/tests/mesh-fp16-io/ps-fp16-pack2.bin");

    fn payload() -> &'static [u8] {
        static PAYLOAD: OnceLock<Vec<u8>> = OnceLock::new();
        PAYLOAD.get_or_init(|| encode(&larp_shader::emit::translate(TRANSLATED).expect("the fixture translates")))
    }

    fn vsh2() -> Vec<u8> {
        let mut older = payload().to_vec();
        older[..4].copy_from_slice(b"VSH2");
        older
    }

    type Never = fn(&[u8]) -> Result<HostShader, String>;

    fn converter(id: &'static str) -> Translate<'static, Never> {
        Translate {
            id,
            translate: |_| unreachable!("a certified lookup never translates"),
            ran: AtomicBool::new(false),
            certified: None,
        }
    }

    fn input(build: &[u8; 32], flags: u8, rules: &[u8; 32]) -> Vec<u8> {
        [&build[..], &[1, flags], &rules[..], CONTAINER].concat()
    }

    fn cert(translated: &[u8], flags: u8) -> Cert {
        Cert {
            old_build: OLD,
            new_build: NEW,
            host_profile_digest: PROFILE,
            entries: vec![CertEntry {
                container_blake3: *blake3::hash(CONTAINER).as_bytes(),
                wave32: 1,
                flags,
                rules_old: RULES_OLD,
                rules_new: RULES_NEW,
                translated_blake3: *blake3::hash(translated).as_bytes(),
            }],
        }
    }

    fn old_record(c: &dyn Converter, flags: u8) -> (CacheKey, Vec<u8>) {
        old_record_of(c, flags, payload())
    }

    fn old_record_of(c: &dyn Converter, flags: u8, payload: &[u8]) -> (CacheKey, Vec<u8>) {
        let key = CacheKey::new(c, &input(&OLD, flags, &RULES_OLD));
        (key, [&record_tag(&key, payload).as_bytes()[..], payload].concat())
    }

    fn rekey(c: &dyn Converter, armed: &Armed, new_input: &[u8], stored: (CacheKey, Vec<u8>)) -> Option<Vec<u8>> {
        let key = CacheKey::new(c, new_input);
        rekeyed(armed, c, new_input, &key, |k| (*k == stored.0).then(|| stored.1.clone()))
    }

    #[test]
    fn a_certified_lookup_is_served_from_the_older_record_sealed_under_its_new_key() {
        let c = converter("shader.dxil");
        let armed = cert(payload(), 0).arm(&NEW, &PROFILE).unwrap();
        let new_input = input(&NEW, 0, &RULES_NEW);
        let stored = old_record(&c, 0);
        let old_key = stored.0;
        let record = rekey(&c, &armed, &new_input, stored).expect("certified re-key");
        let new_key = CacheKey::new(&c, &new_input);
        assert_eq!(checked_payload(&new_key, &record), Some(payload()));
        assert_eq!(checked_payload(&old_key, &record), None);
    }

    #[test]
    fn a_lookup_the_certificate_does_not_vouch_for_is_translated() {
        let c = converter("shader.dxil");
        let new_input = input(&NEW, 0, &RULES_NEW);
        let other_payload = cert(b"another translation", 0).arm(&NEW, &PROFILE).unwrap();
        assert_eq!(rekey(&c, &other_payload, &new_input, old_record(&c, 0)), None);
        let armed = cert(payload(), 0).arm(&NEW, &PROFILE).unwrap();
        let (key, mut tampered) = old_record(&c, 0);
        *tampered.last_mut().unwrap() ^= 1;
        assert_eq!(rekey(&c, &armed, &new_input, (key, tampered)), None);
        let (_, record) = old_record(&c, 0);
        assert_eq!(rekey(&c, &armed, &new_input, (CacheKey::new(&c, b"elsewhere"), record)), None);
        assert_eq!(rekey(&c, &armed, &input(&OLD, 0, &RULES_NEW), old_record(&c, 0)), None);
        assert_eq!(rekey(&c, &armed, &input(&NEW, 0, &RULES_OLD), old_record(&c, 0)), None);
        assert_eq!(rekey(&c, &armed, &input(&NEW, 1, &RULES_NEW), old_record(&c, 1)), None);
        assert_eq!(rekey(&c, &armed, &new_input[..40], old_record(&c, 0)), None);
    }

    #[test]
    fn a_certified_record_of_the_older_vsh2_format_is_never_resealed() {
        let c = converter("shader.dxil");
        let new_input = input(&NEW, 0, &RULES_NEW);
        let older = vsh2();
        let vouched = cert(&older, 0).arm(&NEW, &PROFILE).unwrap();
        assert_eq!(rekey(&c, &vouched, &new_input, old_record_of(&c, 0, &older)), None);
        let current = cert(payload(), 0).arm(&NEW, &PROFILE).unwrap();
        assert!(rekey(&c, &current, &new_input, old_record_of(&c, 0, payload())).is_some());
    }

    #[test]
    fn the_quad_mask_variant_needs_an_entry_of_its_own() {
        let quad = converter(QUAD_MASK_ID);
        let new_input = input(&NEW, 0, &RULES_NEW);
        let plain = cert(payload(), 0).arm(&NEW, &PROFILE).unwrap();
        assert_eq!(rekey(&quad, &plain, &new_input, old_record(&quad, 0)), None);
        let masked = cert(payload(), FLAG_QUAD_MASK).arm(&NEW, &PROFILE).unwrap();
        assert!(rekey(&quad, &masked, &new_input, old_record(&quad, 0)).is_some());
        let c = converter("shader.dxil");
        assert_eq!(rekey(&c, &masked, &new_input, old_record(&c, 0)), None);
    }

    #[test]
    fn a_certificate_arms_only_for_its_build_and_host_profile() {
        let dir = std::env::temp_dir().join(format!("larp-viccert-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CERT_FILE);
        std::fs::write(&path, cert(payload(), 0).encode()).unwrap();
        assert_eq!(arm_cert(&dir, &path, &NEW, &PROFILE).map(|a| a.len()), Some(1));
        assert!(arm_cert(&dir, &path, &NEW, &[9; 32]).is_none());
        assert!(arm_cert(&dir, &path, &OLD, &PROFILE).is_none());
        assert!(arm_cert(&dir.join("missing"), &path, &NEW, &PROFILE).is_none());
        assert!(arm_cert(&dir, &dir.join("absent.viccert"), &NEW, &PROFILE).is_none());
        let mut corrupt = cert(payload(), 0).encode();
        corrupt[0] ^= 1;
        std::fs::write(&path, corrupt).unwrap();
        assert!(arm_cert(&dir, &path, &NEW, &PROFILE).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_lookup_already_cached_under_its_new_key_never_reaches_the_certificate() {
        for packed in [false, true] {
            let dir = std::env::temp_dir().join(format!("larp-viccert-hit-{}-{packed}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let cache = Cache::open_with_packfile(&dir, packed).unwrap();
            fn never_translates(_: &[u8]) -> Result<HostShader, String> {
                unreachable!("a cached lookup never translates")
            }
            let consulted = || -> Option<&'static Armed> { panic!("the certificate was consulted") };
            let c = Translate {
                id: "shader.dxil",
                translate: never_translates as Never,
                ran: AtomicBool::new(false),
                certified: Some(Certified { cache: &cache, armed: &consulted }),
            };
            let new_input = input(&NEW, 0, &RULES_NEW);
            let key = CacheKey::new(&c, &new_input);
            match cache.packfile() {
                Some(pack) => pack.put(*key.as_bytes(), b"present".to_vec()).unwrap(),
                None => {
                    let path = cache.path_for(&key);
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(&path, b"present").unwrap();
                }
            }
            assert_eq!(cache.get_or_convert_bytes(&c, &new_input).unwrap(), b"present");
            assert!(!c.ran.load(Ordering::Relaxed));
            drop(c);
            drop(cache);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn dense_user_data_keys_by_its_effect_not_its_spelling() {
        let profile = |set: &[(&str, &str)]| {
            let env: std::collections::BTreeMap<&str, std::ffi::OsString> =
                set.iter().map(|&(k, v)| (k, v.into())).collect();
            let mut hash = blake3::Hasher::new();
            hash_switches(&mut hash, |name| env.get(name).cloned());
            hash.finalize()
        };
        let unset = profile(&[]);
        let dense = |v| profile(&[("LARP_SHADER_DENSE_USER_DATA", v)]);
        assert_eq!(dense("1"), unset);
        assert_eq!(dense("on"), unset);
        assert_ne!(dense("0"), unset);
        assert_eq!(dense("off"), dense("0"));
        assert_ne!(profile(&[("LARP_FLM3", "1")]), unset);
    }

    #[test]
    fn the_build_takes_the_translator_this_file_and_the_host_profile() {
        let base = build_digest(&[0; 32], &[0; 32], &[0; 32]);
        assert_ne!(build_digest(&[1; 32], &[0; 32], &[0; 32]), base);
        assert_ne!(build_digest(&[0; 32], &[1; 32], &[0; 32]), base);
        assert_ne!(build_digest(&[0; 32], &[0; 32], &[1; 32]), base);
        assert_ne!(self_digest(), [0; 32]);
    }
}

#[cfg(test)]
mod cert_store_tests {
    use super::*;
    use larp_pipeline::cert::CertEntry;

    const OLD: [u8; 32] = [11; 32];
    const NEW: [u8; 32] = [12; 32];
    const PROFILE: [u8; 32] = [13; 32];
    const RULES_OLD: [u8; 32] = [14; 32];
    const RULES_NEW: [u8; 32] = [15; 32];
    const CONTAINER: &[u8] = include_bytes!("../../larp-shader/tests/mesh-fp16-io/ps-fp16-pack2.bin");

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Layout {
        Packfile,
        PerFile,
    }

    fn never(_: &[u8]) -> Result<HostShader, String> {
        panic!("a certified upgrade never translates")
    }

    fn key_for(build: &[u8; 32], rules: &[u8; 32], wave32: bool) -> CacheKey {
        let converter = Translate { id: "shader.dxil", translate: never, ran: AtomicBool::new(false), certified: None };
        CacheKey::new(&converter, &[&build[..], &[u8::from(wave32), 0], &rules[..], CONTAINER].concat())
    }

    fn open(dir: &Path, layout: Layout) -> Cache {
        let cache = Cache::open_with_packfile(dir, layout == Layout::Packfile).unwrap();
        assert_eq!(cache.packfile_enabled(), layout == Layout::Packfile);
        cache
    }

    fn store(cache: &Cache, key: &CacheKey, record: Vec<u8>) {
        match cache.packfile() {
            Some(pack) => {
                pack.put(*key.as_bytes(), record).unwrap();
                pack.flush().unwrap();
            }
            None => {
                let path = cache.path_for(key);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, record).unwrap();
            }
        }
    }

    fn with_distinct_sparse_places(mut shader: HostShader) -> HostShader {
        if shader.user_data.is_empty() {
            shader.user_data.push(UserData {
                index: 0,
                slot: 0,
                root: RootType::Table,
                dword: 0,
                sparse: 0,
            });
        }
        for (n, u) in shader.user_data.iter_mut().enumerate() {
            u.sparse = u.index + 40 + 3 * n as u32;
        }
        shader
    }

    fn upgrade(old: Layout, new: Layout) {
        let wave32 = larp_shader::emit::host_uses_wave32();
        let shader = with_distinct_sparse_places(larp_shader::emit::translate(CONTAINER).expect("the fixture translates"));
        let payload = encode(&shader);
        let dir = std::env::temp_dir().join(format!("larp-viccert-{old:?}-{new:?}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let old_key = key_for(&OLD, &RULES_OLD, wave32);
        store(&open(&dir, old), &old_key, [&record_tag(&old_key, &payload).as_bytes()[..], &payload].concat());
        let cert = Cert {
            old_build: OLD,
            new_build: NEW,
            host_profile_digest: PROFILE,
            entries: vec![CertEntry {
                container_blake3: *blake3::hash(CONTAINER).as_bytes(),
                wave32: u8::from(wave32),
                flags: 0,
                rules_old: RULES_OLD,
                rules_new: RULES_NEW,
                translated_blake3: *blake3::hash(&payload).as_bytes(),
            }],
        };
        let armed: &'static Armed = Box::leak(Box::new(cert.arm(&NEW, &PROFILE).unwrap()));
        let new_key = key_for(&NEW, &RULES_NEW, wave32);
        let lookup = |cache: &Cache, armed: &(dyn Fn() -> Option<&'static Armed> + Sync)| {
            cached(cache, "shader.dxil", &NEW, wave32, 0, &RULES_NEW, CONTAINER, never, armed).unwrap()
        };

        let cache = open(&dir, new);
        let serve = move || Some(armed);
        let (served, entry) = lookup(&cache, &serve);
        assert_eq!(served, shader);
        assert_eq!(entry.expect("a cache entry").read_dxil().as_deref(), Some(&shader.dxil[..]));
        match cache.packfile() {
            Some(pack) => {
                assert!(pack.contains(new_key.as_bytes()));
                assert!(!cache.path_for(&new_key).exists());
            }
            None => assert!(cache.path_for(&new_key).is_file()),
        }
        cache.flush().unwrap();
        drop(cache);

        let reopened = open(&dir, new);
        let consulted = || -> Option<&'static Armed> { panic!("the new key is cached, the certificate is not consulted") };
        let (again, _) = lookup(&reopened, &consulted);
        assert_eq!(again, shader);
        drop(reopened);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_packfile_record_of_the_older_build_serves_the_packfile_without_translating() {
        upgrade(Layout::Packfile, Layout::Packfile);
    }

    #[test]
    fn a_per_file_record_of_the_older_build_serves_the_packfile_without_translating() {
        upgrade(Layout::PerFile, Layout::Packfile);
    }

    #[test]
    fn a_per_file_record_of_the_older_build_serves_the_per_file_cache_without_translating() {
        upgrade(Layout::PerFile, Layout::PerFile);
    }

    fn a_vsh2_record_under_the_current_key_is_translated_again(layout: Layout) {
        let wave32 = larp_shader::emit::host_uses_wave32();
        let shader = larp_shader::emit::translate(CONTAINER).expect("the fixture translates");
        let mut older = encode(&shader);
        older[..4].copy_from_slice(b"VSH2");
        let dir = std::env::temp_dir().join(format!("larp-shader-vsh2-{layout:?}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let key = key_for(&NEW, &RULES_NEW, wave32);
        let cache = open(&dir, layout);
        store(&cache, &key, [&record_tag(&key, &older).as_bytes()[..], &older].concat());
        let translations = std::sync::atomic::AtomicUsize::new(0);
        let translate = |c: &[u8]| {
            translations.fetch_add(1, Ordering::Relaxed);
            larp_shader::emit::translate(c).map_err(|e| e.to_string())
        };
        let unarmed = || -> Option<&'static Armed> { None };
        let (served, entry) = cached(&cache, "shader.dxil", &NEW, wave32, 0, &RULES_NEW, CONTAINER, translate, &unarmed).unwrap();
        assert_eq!(translations.load(Ordering::Relaxed), 1);
        assert_eq!(served, shader);
        assert_eq!(entry.expect("a cache entry").read_dxil().as_deref(), Some(&shader.dxil[..]));
        let record = cache.get_bytes(&key).expect("the record was replaced");
        assert_eq!(checked_payload(&key, &record).map(|p| &p[..4]), Some(&MAGIC[..]));
        drop(cache);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_vsh2_packfile_record_is_translated_again_and_replaced_by_vsh3() {
        a_vsh2_record_under_the_current_key_is_translated_again(Layout::Packfile);
    }

    #[test]
    fn a_vsh2_per_file_record_is_translated_again_and_replaced_by_vsh3() {
        a_vsh2_record_under_the_current_key_is_translated_again(Layout::PerFile);
    }

    #[test]
    fn a_worker_copy_of_the_packfile_serves_a_per_file_record_without_translating() {
        let wave32 = larp_shader::emit::host_uses_wave32();
        let shader = larp_shader::emit::translate(CONTAINER).expect("the fixture translates");
        let payload = encode(&shader);
        let dir = std::env::temp_dir().join(format!("larp-shader-worker-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let key = key_for(&NEW, &RULES_NEW, wave32);
        let path = open(&dir, Layout::PerFile).path_for(&key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [&record_tag(&key, &payload).as_bytes()[..], &payload].concat()).unwrap();
        let unarmed = || -> Option<&'static Armed> { None };
        let lookup = |cache: &Cache| {
            cached(cache, "shader.dxil", &NEW, wave32, 0, &RULES_NEW, CONTAINER, never, &unarmed).unwrap().0
        };

        let main = open(&dir, Layout::Packfile);
        assert_eq!(lookup(&main).dxil, shader.dxil);
        main.flush().unwrap();
        drop(main);
        let worker = dir.join("worker");
        std::fs::create_dir_all(&worker).unwrap();
        for name in ["shaders.data", "shaders.index"] {
            std::fs::copy(dir.join(name), worker.join(name)).unwrap();
        }
        let copy = open(&worker, Layout::Packfile);
        assert_eq!(lookup(&copy).dxil, shader.dxil);
        drop(copy);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
#[test]
fn a_shader_packfile_owned_by_another_process_is_refused_before_any_export() {
    let root = std::env::temp_dir().join(format!("larp-shader-cache-ro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let owner = Cache::open_with_packfile(root.join("shaders"), true).unwrap();
    let reader = Cache::open_with_packfile(root.join("shaders"), true).unwrap();
    assert!(reader.packfile().unwrap().is_read_only());
    assert!(writable_packfile(None).is_err());
    assert!(writable_packfile(Some(&reader)).unwrap_err().contains("another process"));
    assert!(!read_only_packfile(&root, true).contains("another process"));
    assert!(read_only_packfile(&root, true).contains("could not remove"));
    let refused = root.join("refused");
    assert!(export_snapshot_of(Some(&reader), &refused).is_err());
    assert!(!refused.exists());
    assert!(writable_packfile(Some(&owner)).is_ok());
    export_snapshot_of(Some(&owner), &root.join("exported")).unwrap();
    drop((owner, reader));
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(test)]
#[test]
fn a_program_s_inputs_follow_its_flags_its_rules_by_hash_and_its_bytes() {
    let base = program_inputs_of(0, &[1; 32], b"container");
    assert_eq!(base, program_inputs_of(0, &[1; 32], b"container"));
    assert_ne!(base, program_inputs_of(2, &[1; 32], b"container"));
    assert_ne!(base, program_inputs_of(0, &[2; 32], b"container"));
    assert_ne!(base, program_inputs_of(0, &[1; 32], b"container2"));
}

#[cfg(test)]
#[test]
fn a_compute_program_s_inputs_are_taken_once_the_compute_bank_is_settled() {
    const CHILD: &str = "LARP_TEST_PROGRAM_INPUTS_BANK_CHILD";
    const NAME: &str = "shader_cache::a_compute_program_s_inputs_are_taken_once_the_compute_bank_is_settled";
    const CONTAINER: &[u8] = include_bytes!("../../larp-shader/tests/rayquery-dead-lds/dead_lds_cs.bin");
    if std::env::var_os(CHILD).is_some() {
        let first = program_inputs(CONTAINER);
        assert_ne!(crate::pipeline::cs_canon::cs_bank0(), larp_shader::emit::CsBank0::default());
        assert_eq!(first, program_inputs(CONTAINER));
        return;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", NAME, "--test-threads=1"])
        .env(CHILD, "1")
        .env("LARP_CS_S23_SINGLE_BANK", "1")
        .env("LARP_CS_SINGLE_ROOT", "1")
        .env_remove("LARP_OPT_ACTIVE")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(child.status.success() && stdout.contains("1 passed"), "{stdout}{}", String::from_utf8_lossy(&child.stderr));
}
