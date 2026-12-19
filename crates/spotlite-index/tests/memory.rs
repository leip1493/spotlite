//! Carga masiva con `Index::from_entries`: comportamiento correcto y
//! estimación estable de memoria, sin medir tiempos.

use spotlite_core::entry::Entry;
use spotlite_index::Index;

const N: usize = 20_000;
/// Tamaño actual de `Slot` (cubierto también por el test unitario). Si se
/// reduce, este mínimo sigue siendo válido como cota inferior holgada.
const SLOT_BYTES: usize = 56;

fn bulk_entries() -> Vec<Entry> {
    (0..N)
        .map(|i| {
            Entry::from_path(
                format!(r"C:\bulk\dir{}\file_{i:05}.txt", i % 128),
                false,
                i as u64,
                1_700_000_000 + i as u64,
                i as u64 + 1,
            )
        })
        .collect()
}

#[test]
fn from_entries_bulk_load_is_correct_and_memory_estimate_is_bounded() {
    let entries = bulk_entries();
    let total_names: usize = entries.iter().map(|entry| entry.name.len()).sum();
    let idx = Index::from_entries(entries);

    assert_eq!(idx.len(), N);
    assert!(!idx.is_empty());

    // Lookup por path (tabla hash) y búsqueda por nombre siguen funcionando.
    let sample = idx
        .find_by_path(r"C:\bulk\dir7\file_00007.txt")
        .expect("la entrada de muestra debe existir");
    assert_eq!(sample.file_id, 8);
    assert_eq!(sample.size, 7);
    assert_eq!(sample.name, "file_00007.txt");

    let hits = idx.search("file_19999", 5);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].file_id, 20_000);
    let (_, total) = idx.search_with_total("'file_000", 10);
    assert_eq!(total, 100);

    // La estimación incluye al menos la capacidad de slots y la arena de
    // nombres, y no muestra un desperdicio desproporcionado frente al lote.
    let estimated = idx.estimated_bytes();
    let minimum = N * SLOT_BYTES + total_names;
    assert!(
        estimated >= minimum,
        "estimación {estimated} menor que el mínimo {minimum}"
    );
    let maximum = N * 150 + total_names * 2;
    assert!(
        estimated < maximum,
        "estimación {estimated} desproporcionada (máximo {maximum})"
    );

    // Round-trip del lote construido.
    let roundtrip = Index::from_entries(idx.entries());
    assert_eq!(roundtrip.len(), N);
    assert_eq!(roundtrip.entries(), idx.entries());
}
