//! ODIX builder: takes entries, extra keys and templates and writes a file.
//!
//! Builds are reproducible: the same input and settings give the same bytes,
//! except for the UUID and the creation time in META, which the caller sets.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use rayon::prelude::*;

use odix_core::format::{self, sec, FtsStats, Header, Meta, SectionEntry, SectionType, TokenizerProfile};
use odix_core::render::{Renderer, Templates};
use odix_core::view::{Limits, Views};
use odix_core::{fts, text, varint};

pub mod job;
pub mod toc;

use job::{Job, Meter, NoJob, Phase};

#[derive(Clone, Debug)]
pub struct Settings {
    /// Target uncompressed block size in bytes (4–64 KB).
    pub block_size: usize,
    /// Trained zstd dictionary size; 0 disables ZDIC.
    pub dict_size: usize,
    /// Share of the body bytes used for training, capped at `sample_max`
    /// bytes. The samples are spread evenly over the whole dictionary.
    pub sample_fraction: f64,
    /// Most bytes of samples; 0 means `SAMPLE_PER_DICT_BYTE` times `dict_size`.
    pub sample_max: usize,
    pub level: i32,
    pub fts: bool,
}

/// The most sample bytes per dictionary byte (about 33 MB for 112 KB). On a
/// test set, 300 gave the same file sizes as uncapped 10% samples and
/// trained 2–3 times faster on large dictionaries; 100 (zstd's suggestion)
/// made files up to 0.5% larger.
pub const SAMPLE_PER_DICT_BYTE: usize = 300;

impl Settings {
    fn sample_cap(&self) -> usize {
        if self.sample_max > 0 {
            self.sample_max
        } else {
            self.dict_size * SAMPLE_PER_DICT_BYTE
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            block_size: 16 * 1024,
            dict_size: 112 * 1024,
            sample_fraction: 0.1,
            sample_max: 0,
            level: 19,
            fts: true,
        }
    }
}

pub struct InputEntry {
    /// Display headword, or the title of a page. The body comes from
    /// `BuildInput::bodies`, by the entry's index.
    pub headword: String,
    /// Pages get ids after every headword entry and no key.
    pub is_page: bool,
}

/// Where the builder reads entry bodies from, by index in `BuildInput::entries`.
/// Bodies are read when they are needed (training, full-text index, each block),
/// so a converter can keep them on disk instead of in memory.
pub trait BodySource: Send + Sync {
    fn body_len(&self, i: usize) -> usize;
    /// Appends body `i` (UTF-8) to `out`.
    fn read_body(&self, i: usize, out: &mut Vec<u8>) -> Result<()>;
}

/// Bodies held in memory.
pub struct VecBodies(pub Vec<String>);

impl BodySource for VecBodies {
    fn body_len(&self, i: usize) -> usize {
        self.0[i].len()
    }
    fn read_body(&self, i: usize, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(self.0[i].as_bytes());
        Ok(())
    }
}

/// An extra key (redirect, variant or inflected form) pointing at an entry
/// given by its index in `BuildInput::entries`.
pub struct InputKey {
    pub key: String,
    pub entry: usize,
    /// The place in the entry it leads to (ANCH). Of several for one key and entry the first counts.
    pub anchor: Option<String>,
}

pub struct BuildInput {
    pub meta: Meta,
    pub entries: Vec<InputEntry>,
    pub bodies: Box<dyn BodySource>,
    pub extra_keys: Vec<InputKey>,
    pub templates: Templates,
    pub uuid: [u8; 16],
    pub resources: bool,
    /// The USER section, as `odix_core::user::encode` makes it (the author's own data).
    pub user_data: Option<Vec<u8>>,
    /// The contents trees (TOCS).
    pub toc: Vec<toc::Node>,
    /// The views of entries in JSON, which must have them. The entries must be in their normal form.
    pub views: Option<Views>,
}

#[derive(Debug, Default)]
pub struct BuildReport {
    /// Input entry index → entry id.
    pub entry_id_of: Vec<u32>,
    pub key_count: u32,
    pub mult_lists: u32,
    pub empty_keys: u32,
    /// Keys that removing `strip_chars` would have left empty, indexed with
    /// nothing removed instead (headwords and redirect keys).
    pub empty_key_fallbacks: u32,
    pub block_count: u32,
    pub dict_bytes: usize,
    pub fts_terms: u32,
    pub sections: Vec<(String, u64)>,
    pub file_size: u64,
    pub timings: Vec<(String, f64)>,
    /// For entries in JSON: what is probably a mistake but does no harm.
    pub remarks: Vec<String>,
}

struct Timer {
    t: Instant,
    out: Vec<(String, f64)>,
}

impl Timer {
    fn lap(&mut self, name: &str) {
        let now = Instant::now();
        self.out.push((name.to_owned(), (now - self.t).as_secs_f64()));
        odix_core::memtrace::mark(name);
        self.t = now;
    }
}

/// [`build_with`] without progress or cancellation.
pub fn build(input: BuildInput, settings: &Settings, out_path: &Path) -> Result<BuildReport> {
    build_with(input, settings, out_path, &NoJob)
}

/// Builds `out_path`, reporting to `job`. A file already there is replaced only by a complete
/// one: when the build fails or is cancelled it stays, and the temporary files are deleted.
pub fn build_with(mut input: BuildInput, settings: &Settings, out_path: &Path, job: &dyn Job) -> Result<BuildReport> {
    job::begin(job, Phase::Keys)?;
    let mut timer = Timer { t: Instant::now(), out: Vec::new() };
    let norm = input.meta.normalization.clone();
    let n_entries = input.entries.len();
    if n_entries == 0 {
        bail!("no entries");
    }
    if n_entries > u32::MAX as usize - 1 {
        bail!("too many entries");
    }

    // ----- order entries and assign ids ----------------------------------
    let checked: Vec<Option<(String, bool)>> = input
        .entries
        .par_iter()
        .map(|e| if e.is_page { None } else { Some(norm.normalize_checked(&e.headword)) })
        .collect();
    let mut empty_key_fallbacks = checked.iter().flatten().filter(|x| x.1).count() as u32;
    let norm_keys: Vec<Option<String>> = checked.into_iter().map(|x| x.map(|x| x.0)).collect();
    let mut order: Vec<usize> = (0..n_entries).collect();
    order.sort_by(|&a, &b| {
        let ea = &input.entries[a];
        let eb = &input.entries[b];
        ea.is_page
            .cmp(&eb.is_page)
            .then_with(|| match (&norm_keys[a], &norm_keys[b]) {
                (Some(x), Some(y)) => x.as_bytes().cmp(y.as_bytes()),
                _ => std::cmp::Ordering::Equal,
            })
            .then_with(|| ea.headword.as_bytes().cmp(eb.headword.as_bytes()))
            .then(a.cmp(&b))
    });
    let mut entry_id_of = vec![0u32; n_entries];
    for (id, &i) in order.iter().enumerate() {
        entry_id_of[i] = id as u32;
    }
    let page_count = input.entries.iter().filter(|e| e.is_page).count() as u32;
    timer.lap("sort entries");
    job::check(job)?;

    // ----- keys -----------------------------------------------------------
    // Flat lists sorted once, rather than a map with a list per key: a large
    // dictionary has about a million keys, and per-key allocations add up.
    // (normalized key, entry id, reached through a variant)
    let mut keys: Vec<(Box<[u8]>, u32, bool)> = Vec::with_capacity(n_entries + input.extra_keys.len());
    let mut empty_keys = 0u32;
    for (i, k) in norm_keys.iter().enumerate() {
        if let Some(k) = k {
            if k.is_empty() {
                empty_keys += 1;
                continue;
            }
            keys.push((k.as_bytes().into(), entry_id_of[i], false));
        }
    }
    // Original spellings of the variant keys, for VARS: (normalized key, 0, spelling) and entry id.
    let mut vars: Vec<(Box<[u8]>, u32)> = Vec::new();
    // For ANCH: (normalized key, 0, spelling, 0, entry id) and the anchor.
    let mut anchors: Vec<(Vec<u8>, &str)> = Vec::new();
    // Also the spellings of headwords that are keys of their own entry under a
    // different spelling (h2o redirects to the entry h₂o): KEYS counts such an
    // entry as reached directly, so the redirect spelling is only kept here.
    for xk in &input.extra_keys {
        let (k, fell_back) = norm.normalize_checked(&xk.key);
        empty_key_fallbacks += fell_back as u32;
        if k.is_empty() {
            empty_keys += 1;
            continue;
        }
        // Spellings equal to the key are kept too at first: "S" and "s" can both
        // redirect to one entry, and a reader that finds only "S" would drop "s".
        if !xk.key.contains(' ') {
            // A spelling can redirect to several entries.
            let mut vk = Vec::with_capacity(k.len() + 1 + xk.key.len());
            vk.extend_from_slice(k.as_bytes());
            vk.push(0);
            vk.extend_from_slice(xk.key.as_bytes());
            if let Some(a) = xk.anchor.as_deref().filter(|a| !a.is_empty()) {
                let mut ak = vk.clone();
                ak.push(0);
                ak.extend_from_slice(&entry_id_of[xk.entry].to_be_bytes());
                anchors.push((ak, a));
            }
            vars.push((vk.into_boxed_slice(), entry_id_of[xk.entry]));
        }
        keys.push((k.into_bytes().into_boxed_slice(), entry_id_of[xk.entry], true));
    }
    let vars_bytes = if vars.is_empty() {
        None
    } else {
        // u32 FST length, the FST, then the id lists of spellings with several entries.
        // A (key, entry) pair whose every spelling equals the key needs no record:
        // the key is the spelling. Keep the others, all spellings of them.
        vars.par_sort_unstable();
        vars.dedup();
        let mut b = fst::MapBuilder::memory();
        let mut lists = Vec::new();
        let mut differing: Vec<u32> = Vec::new();
        let mut kept: Vec<u32> = Vec::new();
        // Spellings of one normalized key are next to each other: 0 sorts first.
        let mut g = 0;
        while g < vars.len() {
            let z = vars[g].0.iter().position(|&b| b == 0).unwrap();
            let norm_key = &vars[g].0[..z];
            let mut h = g;
            while h < vars.len() && vars[h].0.len() > z && vars[h].0[z] == 0 && &vars[h].0[..z] == norm_key {
                h += 1;
            }
            differing.clear();
            for (k, id) in &vars[g..h] {
                // The entry's own headword under this key, spelled differently
                // (H₂O under h2o), also hides a spelling equal to the key.
                let i = order[*id as usize];
                let hw_here = norm_keys[i].as_deref().map(|n| n.as_bytes() == norm_key).unwrap_or(false)
                    && input.entries[i].headword.as_bytes() != norm_key;
                if &k[..z] != &k[z + 1..] || hw_here {
                    differing.push(*id);
                }
            }
            differing.sort_unstable();
            let mut s = g;
            while s < h {
                let mut e = s;
                kept.clear();
                while e < h && vars[e].0 == vars[s].0 {
                    if differing.binary_search(&vars[e].1).is_ok() {
                        kept.push(vars[e].1);
                    }
                    e += 1;
                }
                if !kept.is_empty() {
                    let v = if kept.len() == 1 {
                        kept[0] as u64
                    } else {
                        let off = lists.len() as u64;
                        varint::write(&mut lists, kept.len() as u64);
                        for &id in kept.iter() {
                            varint::write(&mut lists, id as u64);
                        }
                        (1u64 << 63) | off
                    };
                    b.insert(&vars[s].0, v)?;
                }
                s = e;
            }
            g = h;
        }
        let f = b.into_inner()?;
        let mut out = (f.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(&f);
        out.extend_from_slice(&lists);
        Some(out)
    };
    drop(vars);
    let anch_bytes = encode_anchors(anchors)?;
    // Entry-id order within a key; an entry reached both directly and through a variant counts as direct.
    keys.par_sort_unstable();
    let mut mult = Vec::new();
    let mut fst_keys = fst::MapBuilder::memory();
    let mut mult_lists = 0u32;
    let mut key_count = 0u32;
    let mut list: Vec<(u32, bool)> = Vec::new();
    let mut s = 0;
    while s < keys.len() {
        let mut e = s;
        list.clear();
        while e < keys.len() && keys[e].0 == keys[s].0 {
            if list.last().map(|x| x.0) != Some(keys[e].1) {
                list.push((keys[e].1, keys[e].2));
            }
            e += 1;
        }
        let v = if list.len() == 1 {
            let (id, variant) = list[0];
            ((if variant { format::KIND_VARIANT } else { format::KIND_SINGLE }) << 62) | id as u64
        } else {
            let off = mult.len();
            if off > u32::MAX as usize {
                bail!("MULT over 4 GB");
            }
            varint::write(&mut mult, list.len() as u64);
            for &(id, variant) in list.iter() {
                varint::write(&mut mult, ((id as u64) << 1) | variant as u64);
            }
            mult_lists += 1;
            (format::KIND_MULTI << 62) | off as u64
        };
        fst_keys.insert(&keys[s].0, v)?;
        key_count += 1;
        s = e;
    }
    drop(keys);
    let keys_bytes = fst_keys.into_inner()?;
    timer.lap("build keys");
    job::check(job)?;

    // ----- display headwords ----------------------------------------------
    let hwrd = build_hwrd(order.iter().map(|&i| input.entries[i].headword.as_str()), n_entries);
    timer.lap("build headwords");

    // ----- full-text index (before bodies are moved into blocks) ------------
    if input.views.is_some() != (input.meta.content == format::ContentType::Json) {
        bail!("entries in JSON must have views, and no others can");
    }
    let renderer = Renderer::new(&input.meta, input.views.as_ref(), Limits::BUILD)?;
    let remarks = check_json(&input, &order, &renderer, job)?;
    timer.lap("check entries in JSON");
    let mut fts_sections = None;
    let mut fts_terms = 0u32;
    if settings.fts {
        let (ftsi, ftsp, ftsn, stats, nterms) = build_fts(&input, &order, &renderer, job)?;
        fts_terms = nterms;
        input.meta.fts = Some(stats);
        input.meta.tokenizer = Some(TokenizerProfile::standard());
        fts_sections = Some((ftsi, ftsp, ftsn));
        timer.lap("build full-text index");
    }

    // ----- content blocks ---------------------------------------------------
    let src = &*input.bodies;
    // Body lengths in entry-id order.
    let lens: Vec<usize> = order.iter().map(|&i| src.body_len(i)).collect();
    let zdic = if settings.dict_size > 0 {
        job::begin(job, Phase::Train)?;
        // Every step-th entry, across the whole dictionary (not just its
        // start). The step gives `sample_fraction` of the bytes, or fewer
        // when that is over the cap. (Picking by bytes, which favours large
        // entries, made files up to 3% larger.)
        let total: usize = lens.iter().sum();
        let want = ((total as f64 * settings.sample_fraction.clamp(0.0001, 1.0)) as usize).min(settings.sample_cap()).max(1);
        let step = (total as f64 / want as f64).round().max(1.0) as usize;
        let mut buf: Vec<u8> = Vec::new();
        let mut sizes: Vec<usize> = Vec::new();
        for id in (0..n_entries).step_by(step) {
            let len = lens[id];
            // An unusually large entry is left out rather than going far over.
            if len == 0 || buf.len() + len > want + want / 2 {
                continue;
            }
            src.read_body(order[id], &mut buf)?;
            sizes.push(len);
        }
        if sizes.len() >= 8 && buf.len() > settings.dict_size * 4 {
            Some(train_dictionary(&buf, &sizes, settings.dict_size)?)
        } else {
            None
        }
    } else {
        None
    };
    timer.lap("train dictionary");

    // Pack entries into blocks of about block_size bytes.
    let mut plans: Vec<(u32, usize, usize)> = Vec::new(); // (first id, start, end) in id order
    let mut start = 0usize;
    let mut size = 0usize;
    for (id, &len) in lens.iter().enumerate() {
        if id > start && (size + len > settings.block_size || id - start >= u16::MAX as usize) {
            plans.push((start as u32, start, id));
            start = id;
            size = 0;
        }
        size += len;
        if size >= settings.block_size {
            plans.push((start as u32, start, id + 1));
            start = id + 1;
            size = 0;
        }
    }
    if start < n_entries {
        plans.push((start as u32, start, n_entries));
    }
    // Each block's payload is built and compressed in one step on a worker
    // thread, into buffers the thread reuses, so the text is never copied as a
    // whole. Blocks are compressed in batches and appended to BLKS as they come,
    // so only one batch of compressed blocks waits at a time.
    let enc_dict = zdic.as_ref().map(|d| zstd::dict::EncoderDictionary::copy(d, settings.level));
    let flags: u16 = format::CODEC_ZSTD | if zdic.is_some() { format::BLOCK_USES_ZDIC } else { 0 };
    // BLKS goes straight to a temporary file next to the output and is copied
    // into place when the file is written, so it is never held in memory.
    let blks_tmp = TempFile(out_path.with_extension("blks.tmp"));
    let mut blks = BufWriter::with_capacity(1 << 20, fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&blks_tmp.0).with_context(|| format!("creating {}", blks_tmp.0.display()))?);
    let mut blks_len = 0u64;
    let mut blks_hash = xxhash_rust::xxh3::Xxh3::new();
    let mut bidx = Vec::with_capacity(plans.len() * format::BIDX_RECORD);
    const BATCH: usize = 1024;
    let mut meter = Meter::new(job, Phase::Compress, Some(plans.len() as u64))?;
    for batch in plans.chunks(BATCH) {
        let compressed: Vec<(usize, Vec<u8>)> = batch
            .par_iter()
            .map_init(
                || {
                    let mut c = match &enc_dict {
                        Some(d) => zstd::bulk::Compressor::with_prepared_dictionary(d).unwrap(),
                        None => zstd::bulk::Compressor::new(settings.level).unwrap(),
                    };
                    c.include_checksum(true).unwrap();
                    (c, Vec::new(), Vec::new())
                },
                |(c, p, out), &(_, a, b)| -> Result<(usize, Vec<u8>)> {
                    job::check(job)?;
                    let n = b - a;
                    p.clear();
                    p.extend_from_slice(&(n as u32).to_le_bytes());
                    let mut off = 0u32;
                    p.extend_from_slice(&off.to_le_bytes());
                    for &len in &lens[a..b] {
                        off += len as u32;
                        p.extend_from_slice(&off.to_le_bytes());
                    }
                    for id in a..b {
                        src.read_body(order[id], p)?;
                    }
                    out.clear();
                    out.reserve(zstd::zstd_safe::compress_bound(p.len()));
                    c.compress_to_buffer(&p[..], out).context("zstd compression")?;
                    // An exact-size copy: the buffer itself is sized for the worst case.
                    Ok((p.len(), out.clone()))
                },
            )
            .collect::<Result<_>>()?;
        for (plan, (payload_len, comp)) in batch.iter().zip(compressed) {
            bidx.extend_from_slice(&blks_len.to_le_bytes());
            bidx.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            bidx.extend_from_slice(&(payload_len as u32).to_le_bytes());
            bidx.extend_from_slice(&plan.0.to_le_bytes());
            bidx.extend_from_slice(&((plan.2 - plan.1) as u16).to_le_bytes());
            bidx.extend_from_slice(&flags.to_le_bytes());
            blks.write_all(&comp)?;
            blks_hash.update(&comp);
            blks_len += comp.len() as u64;
        }
        meter.add(batch.len() as u64)?;
    }
    meter.finish();
    let blks = SectionData::File { file: blks.into_inner().map_err(|e| e.into_error())?, len: blks_len, hash: blks_hash.digest() };
    drop(lens);
    let block_count = plans.len() as u32;
    timer.lap("compress blocks");

    // ----- templates and META -------------------------------------------------
    let tmpl = if input.templates.is_empty() {
        None
    } else {
        let mut c = zstd::bulk::Compressor::new(19)?;
        c.include_checksum(true)?;
        Some(c.compress(&input.templates.serialize())?)
    };
    let view = match &input.views {
        None => None,
        Some(v) => {
            let mut c = zstd::bulk::Compressor::new(19)?;
            c.include_checksum(true)?;
            let parts = odix_core::views::serialize(v);
            if parts.len() > odix_core::views::MAX_SIZE {
                bail!("the views have over {} MB", odix_core::views::MAX_SIZE >> 20);
            }
            Some(c.compress(&parts)?)
        }
    };
    input.meta.page_count = page_count;
    let meta_bytes = serde_json::to_vec_pretty(&input.meta)?;

    // ----- write the file -----------------------------------------------------
    let mut sections: Vec<(SectionType, u32, SectionData)> = vec![
        (sec::META, format::SECTION_CRITICAL, meta_bytes.into()),
        (sec::KEYS, format::SECTION_CRITICAL, keys_bytes.into()),
    ];
    if !mult.is_empty() {
        sections.push((sec::MULT, format::SECTION_CRITICAL, mult.into()));
    }
    sections.push((sec::HWRD, format::SECTION_CRITICAL, hwrd.into()));
    if let Some(v) = vars_bytes {
        sections.push((sec::VARS, 0, v.into()));
    }
    if let Some(a) = anch_bytes {
        // Not critical: a reader that doesn't know it opens the entry at its start.
        sections.push((sec::ANCH, 0, a.into()));
    }
    sections.push((sec::BIDX, format::SECTION_CRITICAL, bidx.into()));
    let dict_bytes = zdic.as_ref().map_or(0, |d| d.len());
    if let Some(d) = zdic {
        sections.push((sec::ZDIC, format::SECTION_CRITICAL, d.into()));
    }
    sections.push((sec::BLKS, format::SECTION_CRITICAL, blks));
    if let Some(t) = tmpl {
        sections.push((sec::TMPL, 0, t.into()));
    }
    if let Some(v) = view {
        // Critical: a reader that doesn't know it can't show anything, and says so.
        sections.push((sec::VIEW, format::SECTION_CRITICAL, v.into()));
    }
    let mut flags = 0u32;
    if let Some((ftsi, ftsp, ftsn)) = fts_sections {
        sections.push((sec::FTSI, 0, ftsi.into()));
        sections.push((sec::FTSP, 0, ftsp.into()));
        sections.push((sec::FTSN, 0, ftsn.into()));
        flags |= format::FLAG_FTS;
    }
    if !input.toc.is_empty() {
        // Not critical: a reader that doesn't know it has no contents to show.
        sections.push((sec::TOCS, 0, toc::encode(&input.toc, &entry_id_of)?.into()));
    }
    if let Some(u) = input.user_data.take() {
        sections.push((sec::USER, 0, u.into()));
    }
    if input.resources {
        flags |= format::FLAG_RESOURCES;
    }

    let table_len = sections.len() * format::SECTION_ENTRY_LEN;
    let mut off = format::align_up((format::HEADER_LEN + table_len) as u64);
    let mut entries = Vec::new();
    for (kind, sflags, data) in &sections {
        entries.push(SectionEntry {
            kind: *kind,
            flags: *sflags,
            offset: off,
            length: data.len(),
            checksum: data.checksum(),
        });
        off = format::align_up(off + data.len());
    }
    let mut table = Vec::with_capacity(table_len);
    for e in &entries {
        table.extend_from_slice(&e.to_bytes());
    }
    let mut header = Header {
        major: format::MAJOR,
        minor: format::MINOR,
        flags,
        entry_count: n_entries as u32,
        key_count,
        section_table_offset: format::HEADER_LEN as u64,
        section_count: sections.len() as u32,
        crc: 0,
        uuid: input.uuid,
    };
    header.crc = format::header_crc(&header.to_bytes(), &table);

    let tmp_file = TempFile(out_path.with_extension("odix.tmp"));
    let tmp = &tmp_file.0;
    let mut meter = Meter::new(job, Phase::Write, Some(sections.len() as u64))?;
    {
        let f = File::create(tmp).with_context(|| format!("creating {}", tmp.display()))?;
        let mut w = BufWriter::with_capacity(1 << 20, f);
        // Sections first, header last, so a partial file never looks valid.
        w.write_all(&[0u8; format::HEADER_LEN])?;
        w.write_all(&table)?;
        let mut pos = (format::HEADER_LEN + table_len) as u64;
        for (e, (_, _, data)) in entries.iter().zip(&sections) {
            write_zeros(&mut w, e.offset - pos)?;
            data.write_to(&mut w)?;
            pos = e.offset + data.len();
            meter.add(1)?;
        }
        write_zeros(&mut w, format::align_up(pos) - pos)?;
        let mut f = w.into_inner().map_err(|e| e.into_error())?;
        use std::io::{Seek, SeekFrom};
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&header.to_bytes())?;
        f.sync_all()?;
    }
    meter.finish();
    job::check(job)?;
    move_into_place(tmp, out_path)?;
    timer.lap("write file");

    Ok(BuildReport {
        entry_id_of,
        key_count,
        mult_lists,
        empty_keys,
        empty_key_fallbacks,
        block_count,
        dict_bytes,
        fts_terms,
        sections: entries.iter().map(|e| (e.name(), e.length)).collect(),
        file_size: fs::metadata(out_path)?.len(),
        timings: timer.out,
        remarks,
    })
}

/// A section's bytes: in memory, or (BLKS) in a temporary file with its length
/// and checksum worked out while it was written.
enum SectionData {
    Mem(Vec<u8>),
    File { file: File, len: u64, hash: u64 },
}

impl From<Vec<u8>> for SectionData {
    fn from(v: Vec<u8>) -> Self {
        SectionData::Mem(v)
    }
}

impl SectionData {
    fn len(&self) -> u64 {
        match self {
            SectionData::Mem(v) => v.len() as u64,
            SectionData::File { len, .. } => *len,
        }
    }

    fn checksum(&self) -> u64 {
        match self {
            SectionData::Mem(v) => xxhash_rust::xxh3::xxh3_64(v),
            SectionData::File { hash, .. } => *hash,
        }
    }

    fn write_to(&self, w: &mut impl Write) -> std::io::Result<()> {
        match self {
            SectionData::Mem(v) => w.write_all(v),
            SectionData::File { file, len, .. } => {
                use std::io::{Read, Seek, SeekFrom};
                let mut f = file;
                f.seek(SeekFrom::Start(0))?;
                let copied = std::io::copy(&mut f.take(*len), w)?;
                if copied != *len {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                Ok(())
            }
        }
    }
}

/// Renames `from` to `to`, replacing a file already there in one step, so that a crash leaves
/// the old file or the new one. Where the system won't do that, the old file is removed first.
pub fn move_into_place(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to).or_else(|e| {
        if !to.exists() {
            return Err(e);
        }
        fs::remove_file(to)?;
        fs::rename(from, to)
    })
}

/// A file deleted when this is dropped, unless it has been moved away.
pub struct TempFile(pub std::path::PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// `ZDICT_trainFromBuffer` (fastCover, d=8, steps=4) with the k values tried
/// on several threads.
fn train_dictionary(samples: &[u8], sizes: &[usize], dict_size: usize) -> Result<Vec<u8>> {
    use zstd_sys::*;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8) as u32;
    let mut out = vec![0u8; dict_size];
    // SAFETY: all fields are plain numbers; zero means "default" for each.
    let mut p: ZDICT_fastCover_params_t = unsafe { std::mem::zeroed() };
    p.d = 8;
    p.steps = 4;
    p.nbThreads = threads;
    p.zParams.compressionLevel = 3; // ZSTD_CLEVEL_DEFAULT, as ZDICT_trainFromBuffer uses
    // SAFETY: the buffers outlive the call and their lengths are passed with them.
    let n = unsafe {
        ZDICT_optimizeTrainFromBuffer_fastCover(
            out.as_mut_ptr().cast(),
            out.len(),
            samples.as_ptr().cast(),
            sizes.as_ptr(),
            sizes.len() as u32,
            &mut p,
        )
    };
    if unsafe { ZDICT_isError(n) } != 0 {
        bail!("training the zstd dictionary: {}", unsafe { std::ffi::CStr::from_ptr(ZDICT_getErrorName(n)) }.to_string_lossy());
    }
    out.truncate(n);
    Ok(out)
}

/// The ANCH section: an FST after its length, then the anchors, each once. None without any.
fn encode_anchors(mut anchors: Vec<(Vec<u8>, &str)>) -> Result<Option<Vec<u8>>> {
    if anchors.is_empty() {
        return Ok(None);
    }
    // Stable, so of several anchors for one key the first stays.
    anchors.sort_by(|a, b| a.0.cmp(&b.0));
    anchors.dedup_by(|b, a| a.0 == b.0);
    let mut at: std::collections::HashMap<&str, u64> = std::collections::HashMap::new();
    let (mut map, mut area) = (fst::MapBuilder::memory(), Vec::new());
    for (k, a) in &anchors {
        let offset = *at.entry(a).or_insert_with(|| {
            let offset = area.len() as u64;
            varint::write(&mut area, a.len() as u64);
            area.extend_from_slice(a.as_bytes());
            offset
        });
        map.insert(k, offset)?;
    }
    let map = map.into_inner()?;
    let mut out = (map.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(&map);
    out.extend_from_slice(&area);
    Ok(Some(out))
}

fn write_zeros(w: &mut impl Write, n: u64) -> std::io::Result<()> {
    const Z: [u8; 4096] = [0; 4096];
    let mut n = n;
    while n > 0 {
        let k = n.min(4096) as usize;
        w.write_all(&Z[..k])?;
        n -= k as u64;
    }
    Ok(())
}

fn build_hwrd<'a>(headwords: impl Iterator<Item = &'a str>, n: usize) -> Vec<u8> {
    let per = format::HWRD_BLOCK as usize;
    let nblocks = (n + per - 1) / per;
    let mut blocks = Vec::new();
    let mut offsets = Vec::with_capacity(nblocks);
    let header_len = 4 + 4 * nblocks;
    let mut prev: &[u8] = b"";
    for (i, hw) in headwords.enumerate() {
        let b = hw.as_bytes();
        if i % per == 0 {
            offsets.push((header_len + blocks.len()) as u32);
            varint::write(&mut blocks, b.len() as u64);
            blocks.extend_from_slice(b);
        } else {
            let shared = prev.iter().zip(b).take_while(|(x, y)| x == y).count();
            varint::write(&mut blocks, shared as u64);
            varint::write(&mut blocks, (b.len() - shared) as u64);
            blocks.extend_from_slice(&b[shared..]);
        }
        prev = b;
    }
    let mut out = Vec::with_capacity(header_len + blocks.len());
    out.extend_from_slice(&(nblocks as u32).to_le_bytes());
    for o in offsets {
        out.extend_from_slice(&o.to_le_bytes());
    }
    out.extend_from_slice(&blocks);
    out
}

/// The most wrong entries that a build names.
const MAX_WRONG: usize = 20;

/// Entries in JSON: refuses them if one isn't JSON in its normal form, breaks the rules of its
/// fields or can't be rendered, and names the first [`MAX_WRONG`] of those. Returns remarks.
fn check_json(input: &BuildInput, order: &[usize], renderer: &Renderer, job: &dyn Job) -> Result<Vec<String>> {
    let Some(fields) = renderer.fields() else { return Ok(Vec::new()) };
    let mut meter = Meter::new(job, Phase::Check, Some(order.len() as u64))?;
    let mut used = vec![false; fields.len()];
    // Entry ids are in the order of the headwords, so equal ones are near each other, but entries
    // of the same key may have headwords that differ.
    let mut hashes: Vec<(usize, u64)> = Vec::with_capacity(order.len());
    let mut wrong: Vec<String> = Vec::new();
    for chunk in order.chunks(4096) {
        // The outer error ends the build at once, the inner one is of this entry.
        type Checked = std::result::Result<(Vec<bool>, u64), String>;
        let done: Vec<Checked> = chunk
            .par_iter()
            .map(|&i| -> Result<Checked> {
                job::check(job)?;
                let mut b = Vec::new();
                input.bodies.read_body(i, &mut b)?;
                let body = String::from_utf8(b).context("an entry body is not UTF-8")?;
                let headword = &input.entries[i].headword;
                let mut used = vec![false; fields.len()];
                Ok(match renderer.check(headword, &body, &mut used) {
                    Ok(()) => Ok((used, xxhash_rust::xxh3::xxh3_64(body.as_bytes()))),
                    Err(e) => Err(format!("entry {headword:?}: {e}")),
                })
            })
            .collect::<Result<_>>()?;
        for (&i, r) in chunk.iter().zip(done) {
            let (u, hash) = match r {
                Ok(x) => x,
                Err(e) => {
                    wrong.push(e);
                    continue;
                }
            };
            used.iter_mut().zip(u).for_each(|(a, b)| *a |= b);
            hashes.push((i, hash));
        }
        meter.add(chunk.len() as u64)?;
        if wrong.len() >= MAX_WRONG {
            break;
        }
    }
    match wrong.len() {
        0 => {}
        1 => bail!("{}", wrong[0]),
        n if n < MAX_WRONG => bail!("{n} entries are wrong:\n  {}", wrong.join("\n  ")),
        _ => bail!("many entries are wrong; the first {MAX_WRONG}:\n  {}", wrong[..MAX_WRONG].join("\n  ")),
    }
    meter.finish();
    let mut remarks: Vec<String> = (0..fields.len()).filter(|&i| !used[i]).map(|i| {
        let (list, p) = fields.name(i);
        format!("{list} has {p:?}, which names nothing in any entry")
    }).collect();
    let name = |i: usize| input.entries[i].headword.as_str();
    hashes.sort_by(|a, b| (name(a.0), a.1).cmp(&(name(b.0), b.1)));
    let equal: Vec<&str> = hashes.chunk_by(|a, b| a.1 == b.1 && name(a.0) == name(b.0)).filter(|c| c.len() > 1).map(|c| name(c[0].0)).collect();
    if !equal.is_empty() {
        remarks.push(format!("{} headwords have the same entry more than once: {:?}", equal.len(), &equal[..equal.len().min(5)]));
    }
    Ok(remarks)
}

type FtsOut = (Vec<u8>, Vec<u8>, Vec<u8>, FtsStats, u32);

fn build_fts(
    input: &BuildInput,
    order: &[usize],
    renderer: &Renderer,
    job: &dyn Job,
) -> Result<FtsOut> {
    let norm = &input.meta.normalization;
    let n = order.len();
    let mut lens = vec![0u8; n];
    let mut total_len: u64 = 0;
    let mut index: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
    const CHUNK: usize = 16384;
    let mut meter = Meter::new(job, Phase::FullText, Some(n as u64))?;
    for chunk_start in (0..n).step_by(CHUNK) {
        let chunk_end = (chunk_start + CHUNK).min(n);
        let per_entry: Vec<(u32, Vec<(String, u32)>)> = (chunk_start..chunk_end)
            .into_par_iter()
            .map(|id| -> Result<(u32, Vec<(String, u32)>)> {
                job::check(job)?;
                let mut b = Vec::new();
                input.bodies.read_body(order[id], &mut b)?;
                let body = String::from_utf8(b).context("an entry body is not UTF-8")?;
                let mut t = String::new();
                renderer.text(&body, &mut t)?;
                let mut counts: HashMap<String, u32> = HashMap::new();
                let mut len = 0u32;
                text::tokenize(&t, norm, |tok| {
                    len += 1;
                    *counts.entry(tok).or_insert(0) += 1;
                });
                let mut v: Vec<(String, u32)> = counts.into_iter().collect();
                v.sort_unstable();
                Ok((len, v))
            })
            .collect::<Result<_>>()?;
        for (k, (len, terms)) in per_entry.into_iter().enumerate() {
            let id = (chunk_start + k) as u32;
            lens[id as usize] = fts::encode_len(len);
            total_len += len as u64;
            for (term, tf) in terms {
                match index.get_mut(term.as_str()) {
                    Some(p) => p.push((id, tf)),
                    None => {
                        index.insert(term, vec![(id, tf)]);
                    }
                }
            }
        }
        meter.add((chunk_end - chunk_start) as u64)?;
    }
    meter.finish();
    let mut terms: Vec<(String, Vec<(u32, u32)>)> = index.into_iter().collect();
    terms.par_sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let encoded: Vec<Vec<u8>> = terms
        .par_iter()
        .map(|(_, p)| {
            let mut b = Vec::new();
            fts::encode_postings(p, &mut b);
            b
        })
        .collect();
    let mut ftsp = Vec::with_capacity(encoded.iter().map(|e| e.len()).sum());
    let mut ftsi = fst::MapBuilder::memory();
    for ((term, _), enc) in terms.iter().zip(&encoded) {
        ftsi.insert(term.as_bytes(), ftsp.len() as u64)?;
        ftsp.extend_from_slice(enc);
    }
    let stats = FtsStats { doc_count: n as u32, avg_len: total_len as f64 / n.max(1) as f64 };
    Ok((ftsi.into_inner()?, ftsp, lens, stats, terms.len() as u32))
}
