//! Motor de índice en memoria de Spotlite.
//!
//! Almacena las entradas vivas en slots con tombstones reutilizables, los
//! nombres en una arena compacta (`String` contiguo con rangos por slot) y dos
//! mapas para aplicar deltas: `file_id -> slot` y `path -> slot` (este último
//! solo para entradas sin `file_id`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use rayon::prelude::*;
use spotlite_core::delta::Delta;
use spotlite_core::entry::Entry;
use spotlite_core::query;
use spotlite_core::score::{literal_tier, path_tier};

/// Resultado de una búsqueda.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub score: u64,
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: u64,
    pub file_id: u64,
}

#[derive(Debug, Clone)]
struct Slot {
    /// Ruta completa en un `Box<str>` exacto (sin capacidad sobrante) para
    /// reducir el tamaño del slot de 64 a 56 bytes.
    path: Box<str>,
    name_off: u32,
    name_len: u32,
    is_dir: bool,
    size: u64,
    mtime: u64,
    file_id: u64,
    alive: bool,
}

/// Índice en memoria de entradas de archivos y directorios.
#[derive(Debug, Default)]
pub struct Index {
    slots: Vec<Slot>,
    free: Vec<u32>,
    alive_count: usize,
    names: String,
    name_dead: usize,
    by_id: HashMap<u64, u32>,
    /// path (hash FNV-1a 64) -> slot. Da lookups O(1) por path para TODAS las
    /// entradas; si dos paths distintos comparten hash, el hash queda en
    /// `contested_paths` y esas búsquedas caen a un scan lineal.
    path_slots: HashMap<u64, u32>,
    contested_paths: HashSet<u64>,
    /// Se activa si dos slots vivos llegan a compartir path (p. ej. un rename
    /// que colisiona). Mientras esté activo, las búsquedas por path caen a
    /// scan lineal para seguir siendo exactas.
    dup_paths: bool,
    /// Raíces indexadas, en minúsculas y normalizadas (mayor longitud primero).
    /// Si está vacía, la búsqueda es solo por nombre (compatibilidad con
    /// índices construidos sin saber de qué raíz salieron las entradas).
    roots_lower: Vec<String>,
}

/// Señal de cancelación cooperativa para una búsqueda en curso. Las búsquedas
/// canceladas abortan en el próximo chequeo (cada pocos cientos de slots) y
/// devuelven `None` en vez de resultados.
#[derive(Debug, Default)]
pub struct SearchCancel {
    cancelled: AtomicBool,
}

impl SearchCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

const SEARCH_CHUNK: usize = 4096;
const CANCEL_CHECK_EVERY: usize = 256;

struct ChunkOutcome {
    cancelled: bool,
    matches: usize,
    /// Hasta `limit` mejores candidatos del chunk (sin ordenar).
    top: Vec<(u64, u32)>,
}

/// Último separador de path (`\` o `/`).
fn last_separator(path: &str) -> Option<usize> {
    let bytes = path.as_bytes();
    for (index, byte) in bytes.iter().enumerate().rev() {
        if *byte == b'\\' || *byte == b'/' {
            return Some(index);
        }
    }
    None
}

/// Compara un padre (ya sin el separador final) con la clave normalizada de
/// `children_of` sin construir strings.
fn parent_matches(parent: &str, target: &[u8]) -> bool {
    let parent = parent.trim_end_matches(['\\', '/']);
    if parent.len() != target.len() {
        return false;
    }
    parent.bytes().zip(target.iter()).all(|(byte, wanted)| {
        let byte = if byte == b'/' {
            b'\\'
        } else {
            byte.to_ascii_lowercase()
        };
        byte == *wanted
    })
}

/// Normaliza un directorio para comparar paths: `\`, minúsculas y sin
/// separador final salvo que sea imprescindible.
fn normalize_dir_key(dir: &str) -> String {
    let mut s = dir.replace('/', "\\").to_ascii_lowercase();
    while s.len() > 2 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// Normaliza una raíz para comparar con paths en minúsculas: `\`, sin
/// separador final salvo raíces de unidad (`c:\`).
fn normalize_root(root: &str) -> Option<String> {
    let mut s = root.replace('/', "\\").to_lowercase();
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    if s.is_empty() {
        return None;
    }
    if s.len() == 2 && s.as_bytes()[1] == b':' {
        s.push('\\');
    }
    Some(s)
}

fn path_hash(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in path.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl Index {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.alive_count
    }

    pub fn is_empty(&self) -> bool {
        self.alive_count == 0
    }

    /// Fija las raíces indexadas: habilita que un término libre matchee las
    /// carpetas relativas a la raíz (tiers de path). Reemplaza las anteriores.
    pub fn set_roots<I, S>(&mut self, roots: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut out: Vec<String> = roots
            .into_iter()
            .filter_map(|r| normalize_root(r.as_ref()))
            .collect();
        out.sort();
        out.dedup();
        out.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        self.roots_lower = out;
    }

    /// Versión encadenable de [`Index::set_roots`].
    pub fn with_roots<I, S>(mut self, roots: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.set_roots(roots);
        self
    }

    pub fn upsert(&mut self, entry: Entry) {
        let existing = if entry.file_id != 0 {
            self.by_id.get(&entry.file_id).copied()
        } else {
            None
        }
        // Unicidad de path: si el índice ya tiene una entrada viva en ese path
        // (p. ej. indexada por el walker con file_id real y ahora actualizada
        // por el watcher con file_id 0, o al revés), se actualiza esa entrada.
        .or_else(|| self.slot_for_path(&entry.path));
        match existing {
            Some(idx) => {
                let idx = idx as usize;
                let mut entry = entry;
                // Conservar el file_id conocido si la actualización no lo trae.
                if entry.file_id == 0 {
                    entry.file_id = self.slots[idx].file_id;
                }
                // Unicidad por path: si otros slots vivos ocupan el path
                // destino de la actualización (p. ej. tras un rename que
                // colisionó y dejó más de un duplicado), se desalojan todos.
                let duplicates = self.other_slots_with_path(&entry.path, idx);
                for other in duplicates {
                    self.remove_slot(other);
                }
                self.update_slot(idx, entry);
            }
            None => {
                let idx = self.alloc_slot(entry);
                let file_id = self.slots[idx].file_id;
                if file_id != 0 {
                    self.by_id.insert(file_id, idx as u32);
                }
                self.set_path_slot(idx as u32);
                self.alive_count += 1;
            }
        }
    }

    pub fn remove_file_id(&mut self, file_id: u64) -> bool {
        if file_id == 0 {
            return false;
        }
        let Some(idx) = self.by_id.get(&file_id).copied() else {
            return false;
        };
        let idx = idx as usize;
        let (dir_path, is_dir) = {
            let slot = &self.slots[idx];
            (slot.path.to_string(), slot.is_dir)
        };
        let removed = self.remove_slot(idx);
        if removed && is_dir {
            let descendants: Vec<usize> = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.alive && is_descendant_path(&s.path, &dir_path))
                .map(|(i, _)| i)
                .collect();
            for child in descendants {
                self.remove_slot(child);
            }
        }
        self.maybe_compact_names();
        removed
    }

    /// Busca una entrada viva por su ruta exacta.
    pub fn find_by_path(&self, path: &str) -> Option<Entry> {
        let idx = self.slot_for_path(path)? as usize;
        let slot = &self.slots[idx];
        let start = slot.name_off as usize;
        let end = start + slot.name_len as usize;
        Some(Entry {
            path: slot.path.to_string(),
            name: self.names[start..end].to_string(),
            is_dir: slot.is_dir,
            size: slot.size,
            mtime: slot.mtime,
            file_id: slot.file_id,
        })
    }

    /// Baja la entrada con esa ruta exacta; si es un directorio, baja también
    /// todos sus descendientes. Devuelve `false` si no existía.
    pub fn remove_by_path(&mut self, path: &str) -> bool {
        let Some(idx) = self.slot_for_path(path) else {
            return false;
        };
        let idx = idx as usize;
        let (dir_path, is_dir) = {
            let slot = &self.slots[idx];
            (slot.path.to_string(), slot.is_dir)
        };
        let removed = self.remove_slot(idx);
        if removed && is_dir {
            let descendants: Vec<usize> = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.alive && is_descendant_path(&s.path, &dir_path))
                .map(|(i, _)| i)
                .collect();
            for child in descendants {
                self.remove_slot(child);
            }
        }
        self.maybe_compact_names();
        removed
    }

    /// Slot vivo con esa ruta exacta. Camino normal O(1) por hash; solo cae a
    /// scan lineal si ese hash está contestado (colisión entre paths).
    fn slot_for_path(&self, path: &str) -> Option<u32> {
        let h = path_hash(path);
        if self.dup_paths || self.contested_paths.contains(&h) {
            return self
                .slots
                .iter()
                .position(|s| s.alive && s.path.as_ref() == path)
                .map(|i| i as u32);
        }
        let &idx = self.path_slots.get(&h)?;
        let i = idx as usize;
        if i < self.slots.len() && self.slots[i].alive && self.slots[i].path.as_ref() == path {
            Some(idx)
        } else {
            None
        }
    }

    /// Otros slots vivos (distintos de `except`) con ese path exacto.
    fn other_slots_with_path(&self, path: &str, except: usize) -> Vec<usize> {
        if self.dup_paths || self.contested_paths.contains(&path_hash(path)) {
            return self
                .slots
                .iter()
                .enumerate()
                .filter(|(i, s)| *i != except && s.alive && s.path.as_ref() == path)
                .map(|(i, _)| i)
                .collect();
        }
        self.slot_for_path(path)
            .map(|i| i as usize)
            .filter(|&i| i != except)
            .into_iter()
            .collect()
    }

    /// Registra `idx` en el mapa de paths usando el path ya guardado en el slot.
    fn set_path_slot(&mut self, idx: u32) {
        let h = path_hash(&self.slots[idx as usize].path);
        if let Some(&other) = self.path_slots.get(&h)
            && other != idx
        {
            let o = other as usize;
            if o < self.slots.len() && self.slots[o].alive {
                if self.slots[o].path != self.slots[idx as usize].path {
                    self.contested_paths.insert(h);
                } else {
                    self.dup_paths = true;
                }
            }
        }
        self.path_slots.insert(h, idx);
    }

    fn clear_path_slot(&mut self, idx: u32, path: &str) {
        let h = path_hash(path);
        if self.path_slots.get(&h) == Some(&idx) {
            self.path_slots.remove(&h);
        }
    }

    pub fn rename_file_id(&mut self, file_id: u64, new_path: &str) -> bool {
        if file_id == 0 {
            return false;
        }
        let Some(idx) = self.by_id.get(&file_id).copied().map(|i| i as usize) else {
            return false;
        };
        let slot = &self.slots[idx];
        let is_dir = slot.is_dir;
        let normalized = Entry::from_path(new_path, is_dir, slot.size, slot.mtime, file_id);
        let new_path_box = normalized.path.clone().into_boxed_str();
        let old_path = std::mem::replace(&mut self.slots[idx].path, new_path_box);
        self.set_name(idx, &normalized.name);
        self.clear_path_slot(idx as u32, &old_path);
        self.set_path_slot(idx as u32);
        if is_dir {
            let descendants: Vec<usize> = self
                .slots
                .iter()
                .enumerate()
                .filter(|(i, s)| *i != idx && s.alive && is_descendant_path(&s.path, &old_path))
                .map(|(i, _)| i)
                .collect();
            for child in descendants {
                let new_child_path =
                    rewrite_child_path(&self.slots[child].path, &old_path, &normalized.path);
                let child_slot = &self.slots[child];
                let child_entry = Entry::from_path(
                    new_child_path,
                    child_slot.is_dir,
                    child_slot.size,
                    child_slot.mtime,
                    child_slot.file_id,
                );
                self.set_name(child, &child_entry.name);
                let old_child_path = std::mem::replace(
                    &mut self.slots[child].path,
                    child_entry.path.into_boxed_str(),
                );
                self.clear_path_slot(child as u32, &old_child_path);
                self.set_path_slot(child as u32);
            }
        }
        self.maybe_compact_names();
        true
    }

    pub fn apply(&mut self, delta: &Delta) -> bool {
        match delta {
            Delta::Upsert(entry) => {
                self.upsert(entry.clone());
                true
            }
            Delta::Remove { file_id } => self.remove_file_id(*file_id),
            Delta::Rename { file_id, new_path } => self.rename_file_id(*file_id, new_path),
        }
    }

    /// Busca `query` en el índice y devuelve hasta `limit` resultados.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        self.search_with_total(query, limit).0
    }

    /// Igual que [`Self::search`], pero además devuelve el total de
    /// coincidencias (sin aplicar `limit`) para que la UI pueda mostrar
    /// «N de M resultados» y pedir más páginas al hacer scroll.
    pub fn search_with_total(&self, query: &str, limit: usize) -> (Vec<Hit>, usize) {
        let cancel = SearchCancel::new();
        self.search_with_total_cancellable(query, limit, &cancel)
            .unwrap_or((Vec::new(), 0))
    }

    /// Como [`Self::search_with_total`], pero aborta cooperativamente si
    /// `cancel` se activa y devuelve `None` (resultados descartados).
    ///
    /// El trabajo se reparte en chunks de `SEARCH_CHUNK` slots; cada chunk
    /// conserva solo sus `limit` mejores candidatos y su conteo de matches, de
    /// modo que una query muy amplia no junta millones de elementos en un
    /// único `Vec`.
    pub fn search_with_total_cancellable(
        &self,
        query: &str,
        limit: usize,
        cancel: &SearchCancel,
    ) -> Option<(Vec<Hit>, usize)> {
        if limit == 0 || self.alive_count == 0 {
            return Some((Vec::new(), 0));
        }
        if cancel.is_cancelled() {
            return None;
        }
        let parsed = query::parse(query);
        let compiled = CompiledQuery::new(&parsed);
        let empty_query = parsed.is_empty();

        let outcomes: Vec<ChunkOutcome> = self
            .slots
            .par_chunks(SEARCH_CHUNK)
            .enumerate()
            .map_init(SearchScratch::new, |scratch, (chunk_idx, chunk)| {
                let base = chunk_idx * SEARCH_CHUNK;
                let mut outcome = ChunkOutcome {
                    cancelled: false,
                    matches: 0,
                    top: Vec::new(),
                };
                for (offset, slot) in chunk.iter().enumerate() {
                    if offset % CANCEL_CHECK_EVERY == 0 && cancel.is_cancelled() {
                        outcome.cancelled = true;
                        outcome.top.clear();
                        return outcome;
                    }
                    if !slot.alive {
                        continue;
                    }
                    let name = self.name_of(slot);
                    let score = if empty_query {
                        Some(0)
                    } else {
                        self.score_slot(slot, name, &compiled, scratch)
                    };
                    if let Some(score) = score {
                        outcome.matches += 1;
                        outcome.top.push((score, (base + offset) as u32));
                    }
                }
                if outcome.top.len() > limit {
                    outcome
                        .top
                        .select_nth_unstable_by(limit - 1, |a, b| self.compare_candidates(a, b));
                    outcome.top.truncate(limit);
                }
                outcome
            })
            .collect();

        let mut total = 0usize;
        let mut merged: Vec<(u64, u32)> = Vec::new();
        for outcome in outcomes {
            if outcome.cancelled {
                return None;
            }
            total += outcome.matches;
            merged.extend(outcome.top);
        }
        if cancel.is_cancelled() {
            return None;
        }
        Some((self.top_k(merged, limit), total))
    }

    /// Comparador de candidatos: mejor score primero, luego path ascendente y
    /// luego índice del slot (orden determinista).
    fn compare_candidates(&self, a: &(u64, u32), b: &(u64, u32)) -> std::cmp::Ordering {
        b.0.cmp(&a.0)
            .then_with(|| self.path_of_idx(a.1).cmp(self.path_of_idx(b.1)))
            .then_with(|| a.1.cmp(&b.1))
    }

    fn top_k(&self, mut hits: Vec<(u64, u32)>, limit: usize) -> Vec<Hit> {
        let cmp = |a: &(u64, u32), b: &(u64, u32)| self.compare_candidates(a, b);
        if hits.len() > limit {
            hits.select_nth_unstable_by(limit - 1, cmp);
            hits.truncate(limit);
        }
        hits.sort_unstable_by(cmp);
        hits.into_iter()
            .map(|(score, idx)| {
                let slot = &self.slots[idx as usize];
                Hit {
                    score,
                    path: slot.path.to_string(),
                    name: self.name_of(slot).to_string(),
                    is_dir: slot.is_dir,
                    size: slot.size,
                    mtime: slot.mtime,
                    file_id: slot.file_id,
                }
            })
            .collect()
    }

    fn score_slot(
        &self,
        slot: &Slot,
        name: &str,
        cq: &CompiledQuery,
        scratch: &mut SearchScratch,
    ) -> Option<u64> {
        if cq.dir_only && !slot.is_dir {
            return None;
        }
        if !query::matches_metadata(
            &cq.meta,
            slot.is_dir,
            name,
            &slot.path,
            slot.size,
            slot.mtime,
        ) {
            return None;
        }
        // Desestructurar permite usar `lower` (prestado) y pedir el path del
        // padre (que muta otros campos) en el mismo loop.
        let SearchScratch {
            matcher,
            lower,
            buf,
            rel_parent_raw,
            rel_parent,
            rel_start,
            rel_valid,
        } = scratch;
        push_lowercase(lower, name);
        // El cache de path del padre está indexado por el path crudo del padre
        // (`rel_parent_raw`): se recalcula solo cuando cambia el directorio.

        if !cq.exts.is_empty() {
            if slot.is_dir {
                return None;
            }
            let ext = extension_of(lower)?;
            if !cq.exts.iter().any(|e| e == ext) {
                return None;
            }
        }
        for x in &cq.excludes {
            if lower.contains(x.as_str()) {
                return None;
            }
        }
        for l in &cq.literals {
            if !lower.contains(l.as_str()) {
                return None;
            }
        }
        for p in &cq.prefixes {
            if !lower.starts_with(p.as_str()) {
                return None;
            }
        }

        let mut tier_sum: u64 = 0;
        let mut fuzzy_sum: u64 = 0;
        for t in &cq.terms {
            match literal_tier(&t.text, lower) {
                Some(tier) => tier_sum += tier as u64,
                None => {
                    if let Some(tier) = slot_path_tier(
                        &slot.path,
                        &self.roots_lower,
                        rel_parent_raw,
                        rel_parent,
                        rel_start,
                        rel_valid,
                        &t.text,
                    ) {
                        tier_sum += tier as u64;
                        continue;
                    }
                    if t.plain && !is_subsequence(&t.text, lower) {
                        return None;
                    }
                    let s = t.pattern.score(Utf32Str::new(name, buf), matcher)?;
                    fuzzy_sum = fuzzy_sum.saturating_add(s as u64);
                }
            }
        }

        let tie = 1023 - (name.chars().count().min(1023) as u64);
        let fuzzy = fuzzy_sum.min((1 << 30) - 1);
        Some((tier_sum << 40) | (fuzzy << 10) | tie)
    }

    pub fn entries(&self) -> Vec<Entry> {
        let mut out: Vec<Entry> = self
            .slots
            .iter()
            .filter(|s| s.alive)
            .map(|s| Entry {
                path: s.path.to_string(),
                name: self.name_of(s).to_string(),
                is_dir: s.is_dir,
                size: s.size,
                mtime: s.mtime,
                file_id: s.file_id,
            })
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.file_id.cmp(&b.file_id)));
        out
    }

    /// Hijos inmediatos indexados de `dir`: primero carpetas, luego archivos,
    /// ordenados alfabéticamente (case-insensitive). Vacío si no hay hijos.
    pub fn children_of(&self, dir: &str) -> Vec<Entry> {
        let target = normalize_dir_key(dir);
        let target_bytes = target.as_bytes();
        let mut out = Vec::new();
        for slot in &self.slots {
            if !slot.alive {
                continue;
            }
            // Comparar sin alocar: buscar el último separador y comparar el
            // padre byte a byte (la mayoría de slots se descartan por largo).
            let path: &str = &slot.path;
            let Some(sep) = last_separator(path) else {
                continue;
            };
            if !parent_matches(&path[..sep], target_bytes) {
                continue;
            }
            out.push(Entry {
                path: slot.path.to_string(),
                name: self.name_of(slot).to_string(),
                is_dir: slot.is_dir,
                size: slot.size,
                mtime: slot.mtime,
                file_id: slot.file_id,
            });
        }
        out.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    pub fn from_entries(entries: Vec<Entry>) -> Self {
        let mut idx = Self::new();
        // Pre-reservar según el tamaño del lote evita reallocaciones y
        // rehashes repetidos al cargar snapshots grandes.
        let total_names: usize = entries.iter().map(|entry| entry.name.len()).sum();
        let with_id: usize = entries.iter().filter(|entry| entry.file_id != 0).count();
        idx.slots.reserve(entries.len());
        idx.names.reserve(total_names);
        idx.by_id.reserve(with_id);
        idx.path_slots.reserve(entries.len());
        for entry in entries {
            idx.upsert(entry);
        }
        idx
    }

    /// Estimación del uso de memoria del índice en bytes.
    ///
    /// Suma la capacidad reservada de los slots, la arena de nombres, la
    /// lista de slots libres, las tablas hash (`by_id`, `path_slots` y
    /// `contested_paths`) y las raíces, además del largo de las rutas
    /// almacenadas. No incluye el overhead interno del asignador ni los
    /// bytes de control de los `HashMap`.
    pub fn estimated_bytes(&self) -> usize {
        let slots = self.slots.capacity() * std::mem::size_of::<Slot>();
        let path_bytes: usize = self.slots.iter().map(|slot| slot.path.len()).sum();
        let free = self.free.capacity() * std::mem::size_of::<u32>();
        let names = self.names.capacity();
        let map_entry = std::mem::size_of::<u64>() + std::mem::size_of::<u32>();
        let by_id = self.by_id.capacity() * map_entry;
        let path_slots = self.path_slots.capacity() * map_entry;
        let contested = self.contested_paths.capacity() * std::mem::size_of::<u64>();
        let roots = self.roots_lower.capacity() * std::mem::size_of::<String>()
            + self.roots_lower.iter().map(String::capacity).sum::<usize>();
        slots + path_bytes + free + names + by_id + path_slots + contested + roots
    }

    fn name_of(&self, slot: &Slot) -> &str {
        let start = slot.name_off as usize;
        &self.names[start..start + slot.name_len as usize]
    }

    fn path_of_idx(&self, idx: u32) -> &str {
        &self.slots[idx as usize].path
    }

    fn remove_slot(&mut self, idx: usize) -> bool {
        {
            let slot = &mut self.slots[idx];
            if !slot.alive {
                return false;
            }
            slot.alive = false;
            self.name_dead += slot.name_len as usize;
            slot.name_len = 0;
        }
        let (path, file_id) = {
            let slot = &mut self.slots[idx];
            (
                std::mem::replace(&mut slot.path, Box::from("")),
                slot.file_id,
            )
        };
        if file_id != 0 {
            self.by_id.remove(&file_id);
        }
        self.clear_path_slot(idx as u32, &path);
        self.alive_count -= 1;
        self.free.push(idx as u32);
        true
    }

    fn alloc_slot(&mut self, entry: Entry) -> usize {
        let (off, len) = self.append_name(&entry.name);
        let slot = Slot {
            path: entry.path.into_boxed_str(),
            name_off: off,
            name_len: len,
            is_dir: entry.is_dir,
            size: entry.size,
            mtime: entry.mtime,
            file_id: entry.file_id,
            alive: true,
        };
        match self.free.pop() {
            Some(idx) => {
                self.slots[idx as usize] = slot;
                idx as usize
            }
            None => {
                self.slots.push(slot);
                self.slots.len() - 1
            }
        }
    }

    fn update_slot(&mut self, idx: usize, entry: Entry) {
        self.set_name(idx, &entry.name);
        let new_path = entry.path.into_boxed_str();
        let slot = &mut self.slots[idx];
        let old_path = std::mem::replace(&mut slot.path, new_path);
        slot.is_dir = entry.is_dir;
        slot.size = entry.size;
        slot.mtime = entry.mtime;
        let old_file_id = std::mem::replace(&mut slot.file_id, entry.file_id);
        if old_file_id != 0 && old_file_id != entry.file_id {
            self.by_id.remove(&old_file_id);
        }
        if entry.file_id != 0 {
            self.by_id.insert(entry.file_id, idx as u32);
        }
        self.clear_path_slot(idx as u32, &old_path);
        self.set_path_slot(idx as u32);
    }

    fn append_name(&mut self, name: &str) -> (u32, u32) {
        let off = self.names.len() as u32;
        self.names.push_str(name);
        (off, name.len() as u32)
    }

    /// Escribe el nombre de un slot en la arena (reusa el rango si entra).
    fn set_name(&mut self, idx: usize, name: &str) {
        let (off, old_len) = {
            let s = &self.slots[idx];
            (s.name_off as usize, s.name_len as usize)
        };
        let old_is_ascii = self.names[off..off + old_len].is_ascii();
        if old_is_ascii && name.len() <= old_len && name.is_ascii() {
            // SAFETY: solo se sobrescriben bytes ASCII sobre bytes ASCII, así
            // que el buffer completo sigue siendo UTF-8 válido.
            let bytes = unsafe { self.names.as_bytes_mut() };
            bytes[off..off + name.len()].copy_from_slice(name.as_bytes());
            self.slots[idx].name_len = name.len() as u32;
            return;
        }
        self.name_dead += old_len;
        let new_off = self.names.len() as u32;
        self.names.push_str(name);
        let slot = &mut self.slots[idx];
        slot.name_off = new_off;
        slot.name_len = name.len() as u32;
        self.maybe_compact_names();
    }

    fn maybe_compact_names(&mut self) {
        const MIN_DEAD: usize = 64 * 1024;
        if self.alive_count == 0 {
            self.names.clear();
            self.name_dead = 0;
            self.dup_paths = false;
            self.contested_paths.clear();
            return;
        }
        if self.name_dead < MIN_DEAD || self.name_dead * 2 < self.names.len() {
            return;
        }
        let mut fresh = String::with_capacity(self.names.len() - self.name_dead);
        for slot in &mut self.slots {
            if !slot.alive {
                continue;
            }
            let start = slot.name_off as usize;
            let end = start + slot.name_len as usize;
            slot.name_off = fresh.len() as u32;
            fresh.push_str(&self.names[start..end]);
        }
        self.names = fresh;
        self.name_dead = 0;
    }
}

struct CompiledTerm {
    text: String,
    pattern: Pattern,
    plain: bool,
}

struct CompiledQuery {
    literals: Vec<String>,
    prefixes: Vec<String>,
    excludes: Vec<String>,
    exts: Vec<String>,
    dir_only: bool,
    /// Query original para filtros de metadatos (`kind:`, `size:`, `fecha:`).
    meta: query::Query,
    terms: Vec<CompiledTerm>,
}

impl CompiledQuery {
    fn new(q: &query::Query) -> Self {
        let terms = q
            .terms
            .iter()
            .map(|t| CompiledTerm {
                text: t.clone(),
                pattern: Pattern::parse(t, CaseMatching::Ignore, Normalization::Never),
                plain: is_plain_term(t),
            })
            .collect();
        Self {
            literals: q.literals.clone(),
            prefixes: q.prefixes.clone(),
            excludes: q.excludes.clone(),
            exts: q.exts.clone(),
            dir_only: q.dir_only,
            meta: q.clone(),
            terms,
        }
    }
}

struct SearchScratch {
    matcher: Matcher,
    lower: String,
    buf: Vec<char>,
    /// Último path crudo de directorio padre para el que se calculó el cache.
    rel_parent_raw: String,
    /// Path del directorio padre en minúsculas (incluye la raíz) y el offset
    /// donde empieza la parte relativa a la raíz. Se reutiliza para todos los
    /// slots seguidos que comparten directorio.
    rel_parent: String,
    rel_start: usize,
    rel_valid: bool,
}

impl SearchScratch {
    fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
            lower: String::new(),
            buf: Vec::new(),
            rel_parent_raw: String::new(),
            rel_parent: String::new(),
            rel_start: 0,
            rel_valid: false,
        }
    }
}

/// Vuelca en `dst` el directorio padre (crudo, sin el nombre) en minúsculas y
/// deja en `rel_start` el offset donde empieza la parte relativa a la raíz que
/// lo contenga (la raíz más larga de `roots`, ya ordenadas así). Devuelve
/// `false` si no cuelga de ninguna raíz.
fn compute_relative_parent_lower(
    parent_raw: &str,
    roots: &[String],
    dst: &mut String,
    rel_start: &mut usize,
) -> bool {
    push_lowercase(dst, parent_raw);
    for root in roots {
        if !dst.starts_with(root.as_str()) {
            continue;
        }
        let rest = &dst[root.len()..];
        let boundary_ok = root.ends_with('\\')
            || rest.is_empty()
            || rest.starts_with('\\')
            || rest.starts_with('/');
        if !boundary_ok {
            continue;
        }
        let rel = rest.trim_start_matches(['\\', '/']);
        *rel_start = root.len() + (rest.len() - rel.len());
        return true;
    }
    false
}

/// Tier de `term_lower` contra el path relativo del padre del slot; `None` si
/// no hay raíces, el path no cuelga de ninguna o el término no está en el path.
/// Cachea el cálculo por path crudo de padre para reusarlo entre archivos del
/// mismo directorio.
#[allow(clippy::too_many_arguments)]
fn slot_path_tier(
    path: &str,
    roots: &[String],
    rel_parent_raw: &mut String,
    rel_parent: &mut String,
    rel_start: &mut usize,
    rel_valid: &mut bool,
    term_lower: &str,
) -> Option<u8> {
    if roots.is_empty() {
        return None;
    }
    let sep = path.rfind(['\\', '/'])?;
    let parent_raw = &path[..sep];
    if rel_parent_raw.as_str() != parent_raw {
        rel_parent_raw.clear();
        rel_parent_raw.push_str(parent_raw);
        *rel_valid = compute_relative_parent_lower(parent_raw, roots, rel_parent, rel_start);
        if *rel_valid && *rel_start >= rel_parent.len() {
            // Padre == raíz: no hay carpetas relativas que mirar.
            *rel_valid = false;
        }
    }
    if !*rel_valid {
        return None;
    }
    path_tier(term_lower, &rel_parent[*rel_start..])
}

/// Vuelca `s` en minúsculas a `dst` sin allocar en el caso ASCII (idéntico a
/// `str::to_lowercase()` para el resto).
fn push_lowercase(dst: &mut String, s: &str) {
    dst.clear();
    if s.is_ascii() {
        dst.reserve(s.len());
        for b in s.bytes() {
            dst.push(b.to_ascii_lowercase() as char);
        }
    } else {
        dst.push_str(&s.to_lowercase());
    }
}

fn is_plain_term(t: &str) -> bool {
    !t.is_empty()
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

/// Subsecuencia case-insensitive barata (solo ASCII, términos `plain`).
fn is_subsequence(term: &str, lower_name: &str) -> bool {
    let mut name_chars = lower_name.chars();
    for c in term.chars() {
        loop {
            match name_chars.next() {
                Some(n) if n == c => break,
                Some(_) => continue,
                None => return false,
            }
        }
    }
    true
}

/// `child` está estrictamente dentro de `dir` (separador `\` o `/` tras el prefijo).
fn is_descendant_path(child: &str, dir: &str) -> bool {
    if child.len() <= dir.len() || !child.starts_with(dir) {
        return false;
    }
    let last = dir.as_bytes()[dir.len() - 1];
    if last == b'\\' || last == b'/' {
        return true;
    }
    let next = child.as_bytes()[dir.len()];
    next == b'\\' || next == b'/'
}

/// Reescribe el prefijo `old_dir` de `child` por `new_dir` conservando el separador.
fn rewrite_child_path(child: &str, old_dir: &str, new_dir: &str) -> String {
    if old_dir.ends_with(['\\', '/']) {
        return format!("{new_dir}{}", &child[old_dir.len()..]);
    }
    let sep = &child[old_dir.len()..old_dir.len() + 1];
    format!("{new_dir}{sep}{}", &child[old_dir.len() + 1..])
}

fn extension_of(name_lower: &str) -> Option<&str> {
    let i = name_lower.rfind('.')?;
    if i == 0 {
        return None;
    }
    Some(&name_lower[i + 1..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, file_id: u64) -> Entry {
        Entry::from_path(path, false, 1, 1, file_id)
    }

    #[test]
    fn arena_stays_bounded_under_variable_length_updates() {
        let mut idx = Index::new();
        idx.upsert(entry("C:\\a.txt", 1));
        for i in 0..20_000usize {
            let width = 10 + (i % 50);
            let name = format!("n{:0width$}.txt", i, width = width);
            idx.upsert(entry(&format!("C:\\{}", name), 1));
        }
        assert_eq!(idx.len(), 1);
        // Sin compactación serían >1 MB; con compactación queda acotado.
        assert!(
            idx.names.len() <= 128 * 1024,
            "arena creció a {} bytes",
            idx.names.len()
        );
        let e = &idx.entries()[0];
        assert_eq!(e.name.chars().count(), 15 + (19_999 % 50));
        assert!(e.path.ends_with(&e.name));
    }

    #[test]
    fn arena_releases_bytes_after_mass_remove() {
        let mut idx = Index::new();
        for i in 1..=5_000u64 {
            idx.upsert(entry(&format!("C:\\dir\\file_{:05}.txt", i), i));
        }
        assert!(idx.names.len() > 64 * 1024);
        for i in 1..=5_000u64 {
            assert!(idx.remove_file_id(i));
        }
        assert!(idx.is_empty());
        assert!(
            idx.names.is_empty(),
            "arena quedó con {} bytes",
            idx.names.len()
        );
        idx.upsert(entry("C:\\dir\\new.txt", 9));
        assert_eq!(idx.entries()[0].name, "new.txt");
        assert_eq!(idx.names, "new.txt");
    }

    #[test]
    fn slots_are_reused_after_remove() {
        let mut idx = Index::new();
        for i in 1..=100u64 {
            idx.upsert(entry(&format!("C:\\keep\\k{:03}.txt", i), i));
        }
        let base_slots = idx.slots.len();
        for i in 0..10_000u64 {
            idx.upsert(entry("C:\\churn\\temp.txt", 10_000));
            assert!(idx.remove_file_id(10_000));
            let _ = i;
        }
        idx.upsert(entry("C:\\churn\\temp.txt", 10_000));
        assert_eq!(idx.slots.len(), base_slots + 1);
        assert_eq!(idx.len(), 101);
    }

    #[test]
    fn search_does_not_allocate_names_per_entry_in_index() {
        // El nombre vive en la arena: los slots solo guardan offsets.
        let idx_ref = Index::from_entries(vec![
            entry(r"C:\a\one.txt", 1),
            entry(r"C:\a\two.txt", 2),
            entry(r"C:\a\three.txt", 3),
        ]);
        let names_bytes: usize = idx_ref.entries().iter().map(|e| e.name.len()).sum();
        assert_eq!(idx_ref.names.len(), names_bytes);
        assert_eq!(std::mem::size_of::<Slot>(), 56);
    }

    #[test]
    fn from_entries_reserves_capacities_for_bulk_load() {
        let n = 10_000usize;
        let entries: Vec<Entry> = (0..n)
            .map(|i| {
                Entry::from_path(
                    format!(r"C:\bulk\dir{}\file_{i:05}.txt", i % 64),
                    false,
                    i as u64,
                    1_700_000_000 + i as u64,
                    i as u64 + 1,
                )
            })
            .collect();
        let total_names: usize = entries.iter().map(|e| e.name.len()).sum();
        let idx = Index::from_entries(entries);
        assert_eq!(idx.len(), n);
        assert_eq!(
            idx.slots.capacity(),
            n,
            "slots debe reservarse exactamente para las entradas"
        );
        assert_eq!(
            idx.names.capacity(),
            total_names,
            "la arena de nombres debe reservarse según la suma de largos"
        );
        assert!(
            idx.by_id.capacity() >= n,
            "by_id debe reservarse para las entradas con file_id"
        );
        assert!(
            idx.path_slots.capacity() >= n,
            "path_slots debe reservarse para todas las entradas"
        );
    }

    #[test]
    fn estimated_bytes_counts_slot_capacity_and_names_arena() {
        let mut idx = Index::new();
        assert_eq!(idx.estimated_bytes(), 0);

        idx.upsert(entry(r"C:\dir\uno.txt", 1));
        let one = idx.estimated_bytes();
        assert!(
            one >= std::mem::size_of::<Slot>() + "uno.txt".len(),
            "estimación inicial demasiado baja: {one}"
        );

        for i in 2..=2_000u64 {
            idx.upsert(entry(&format!(r"C:\dir\archivo_{i:04}.txt"), i));
        }
        assert!(
            idx.estimated_bytes() >= idx.len() * std::mem::size_of::<Slot>(),
            "la estimación debe incluir la capacidad de los slots"
        );
        assert!(
            idx.estimated_bytes() < idx.len() * 256,
            "estimación desproporcionada: {}",
            idx.estimated_bytes()
        );
    }
}

#[cfg(test)]
mod search_path_scratch_tests {
    use super::*;

    #[test]
    fn scratch_recomputes_parent_path_for_each_slot() {
        let a = Entry::from_path(r"C:\docs\suelto.txt", false, 1, 0, 1);
        let b = Entry::from_path(r"C:\docs\pagos itti\objetivo.pdf", false, 1, 0, 2);
        let index = Index::from_entries(vec![a, b]).with_roots([r"C:\docs"]);
        let q = query::parse("itti");
        let cq = CompiledQuery::new(&q);
        let mut scratch = SearchScratch::new();
        let slot0 = index
            .slots
            .iter()
            .find(|s| s.path.ends_with("suelto.txt"))
            .unwrap();
        let slot1 = index
            .slots
            .iter()
            .find(|s| s.path.ends_with("objetivo.pdf"))
            .unwrap();
        let _ = index.score_slot(slot0, index.name_of(slot0), &cq, &mut scratch);
        let hit = index.score_slot(slot1, index.name_of(slot1), &cq, &mut scratch);
        assert!(
            hit.is_some(),
            "con el mismo scratch, el segundo slot debe recalcular su propio padre"
        );
    }

    #[test]
    fn search_with_total_reports_all_matches_beyond_limit() {
        let mk =
            |name: &str, id: u64| Entry::from_path(format!(r"C:\docs\{name}"), false, 1, 0, id);
        let index = Index::from_entries(vec![
            mk("pago1.txt", 1),
            mk("pago2.txt", 2),
            mk("pago3.txt", 3),
            mk("otro.txt", 4),
        ]);
        let (hits, total) = index.search_with_total("pago", 2);
        assert_eq!(hits.len(), 2);
        assert_eq!(total, 3);
        let (all, total_all) = index.search_with_total("pago", 10);
        assert_eq!((all.len(), total_all), (3, 3));
        assert_eq!(index.search("pago", 2).len(), 2);
    }

    #[test]
    fn cancellable_search_returns_none_when_cancelled_before_start() {
        let mk =
            |name: &str, id: u64| Entry::from_path(format!(r"C:\docs\{name}"), false, 1, 0, id);
        let index = Index::from_entries(vec![mk("pago1.txt", 1), mk("pago2.txt", 2)]);
        let cancel = SearchCancel::new();
        cancel.cancel();
        assert!(cancel.is_cancelled());
        assert_eq!(
            index.search_with_total_cancellable("pago", 5, &cancel),
            None
        );
    }

    #[test]
    fn cancellable_search_non_cancelled_matches_plain_search() {
        let mk =
            |name: &str, id: u64| Entry::from_path(format!(r"C:\docs\{name}"), false, 1, 0, id);
        let index = Index::from_entries(vec![
            mk("pago1.txt", 1),
            mk("pago2.txt", 2),
            mk("otro.txt", 3),
        ]);
        let cancel = SearchCancel::new();
        let (hits, total) = index
            .search_with_total_cancellable("pago", 5, &cancel)
            .expect("no cancelada");
        let (plain_hits, plain_total) = index.search_with_total("pago", 5);
        assert_eq!(total, plain_total);
        assert_eq!(hits.len(), plain_hits.len());
        for (a, b) in hits.iter().zip(plain_hits.iter()) {
            assert_eq!(a.path, b.path);
            assert_eq!(a.score, b.score);
        }
    }

    #[test]
    fn top_k_across_parallel_chunks_keeps_order_and_total() {
        let entries: Vec<Entry> = (0..5000u32)
            .map(|i| {
                Entry::from_path(
                    format!(r"C:\docs\pago_{i:05}.txt"),
                    false,
                    1,
                    0,
                    u64::from(i) + 1,
                )
            })
            .collect();
        let index = Index::from_entries(entries);
        let (hits, total) = index.search_with_total("pago", 10);
        assert_eq!(total, 5000);
        assert_eq!(hits.len(), 10);
        for pair in hits.windows(2) {
            let better = pair[0].score > pair[1].score
                || (pair[0].score == pair[1].score && pair[0].path <= pair[1].path);
            assert!(better, "resultados mal ordenados: {:?}", pair);
        }
        let (all, total_all) = index.search_with_total("pago", 10_000);
        assert_eq!((all.len(), total_all), (5000, 5000));
    }

    #[test]
    fn scratch_reuses_path_cache_for_slots_in_the_same_directory() {
        let a = Entry::from_path(r"C:\docs\sub\pago1.txt", false, 1, 0, 1);
        let b = Entry::from_path(r"C:\docs\sub\pago2.txt", false, 1, 0, 2);
        let c = Entry::from_path(r"C:\docs\otra\pago3.txt", false, 1, 0, 3);
        let index = Index::from_entries(vec![a, b, c]).with_roots([r"C:\docs"]);
        let q = query::parse("sub");
        let cq = CompiledQuery::new(&q);
        let mut scratch = SearchScratch::new();
        let hit = |suffix: &str| {
            index
                .slots
                .iter()
                .find(|s| s.path.ends_with(suffix))
                .unwrap()
        };
        let s1 = hit("pago1.txt");
        let s2 = hit("pago2.txt");
        let s3 = hit("pago3.txt");
        assert!(
            index
                .score_slot(s1, index.name_of(s1), &cq, &mut scratch)
                .is_some()
        );
        assert!(
            index
                .score_slot(s2, index.name_of(s2), &cq, &mut scratch)
                .is_some(),
            "el segundo archivo de la misma carpeta debe matchear por path (cache)"
        );
        assert!(
            index
                .score_slot(s3, index.name_of(s3), &cq, &mut scratch)
                .is_none(),
            "otra carpeta no debe heredar el path cacheado"
        );
    }

    #[test]
    fn metadata_filters_kind_size_and_date_in_search_and_hits_carry_meta() {
        let mk = |name: &str, is_dir: bool, size: u64, mtime: u64, id: u64| {
            Entry::from_path(format!(r"C:\docs\{name}"), is_dir, size, mtime, id)
        };
        let mtime_2025 = 1_735_689_600; // 2025-01-01 UTC
        let index = Index::from_entries(vec![
            mk("factura.pdf", false, 2_000_000, mtime_2025, 1),
            mk("chica.pdf", false, 1_000, mtime_2025, 2),
            mk("foto.jpg", false, 3_000_000, mtime_2025 + 400 * 86_400, 3),
            mk("2025", true, 0, mtime_2025, 4),
        ]);
        let (hits, total) = index.search_with_total("kind:pdf size:>1mb", 10);
        assert_eq!(total, 1);
        assert_eq!(hits[0].name, "factura.pdf");
        assert_eq!(hits[0].size, 2_000_000);
        assert_eq!(hits[0].mtime, mtime_2025);
        let (hits, _) = index.search_with_total("kind:imagen fecha:>2025", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "foto.jpg");
        let (hits, _) = index.search_with_total("kind:carpeta", 10);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].is_dir);
    }

    #[test]
    fn children_of_lists_immediate_children_dirs_first_sorted() {
        let mk = |path: &str, is_dir: bool, id: u64| Entry::from_path(path, is_dir, 10, 100, id);
        let index = Index::from_entries(vec![
            mk(r"C:\docs\zeta.txt", false, 1),
            mk(r"C:\docs\Docs", true, 2),
            mk(r"C:\docs\alpha.txt", false, 3),
            mk(r"C:\docs\Docs\hijo.txt", false, 4),
            mk(r"C:\otro\fuera.txt", false, 5),
        ]);
        let kids = index.children_of(r"C:\docs");
        let names: Vec<&str> = kids.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Docs", "alpha.txt", "zeta.txt"]);
        assert!(kids[0].is_dir);
        let sub = index.children_of(r"C:/docs/Docs/");
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].name, "hijo.txt");
        assert!(index.children_of(r"C:\vacio").is_empty());
    }
}
