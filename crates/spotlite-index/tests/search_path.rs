//! Búsqueda con contexto de path (VS10): cuando el índice conoce sus raíces,
//! un término libre que no está en el nombre puede matchear carpetas relativas
//! a la raíz. Los ancestros por encima de la raíz no se miran.

use spotlite_core::entry::Entry;
use spotlite_index::Index;

fn f(path: &str) -> Entry {
    Entry::from_path(path, false, 10, 0, 0)
}

fn d(path: &str) -> Entry {
    Entry::from_path(path, true, 0, 0, 0)
}

const DOCS: &str = r"C:\Users\User\Documents";

fn docs_index() -> Index {
    let entries = vec![
        d(&format!(r"{DOCS}\Pagos ITTI")),
        f(&format!(
            r"{DOCS}\Pagos ITTI\Luis Izquierdo - mayo 2025.pdf"
        )),
        f(&format!(r"{DOCS}\Pagos ITTI\notas.txt")),
        f(&format!(r"{DOCS}\Otros\gastos.pdf")),
        f(&format!(r"{DOCS}\suelto.pdf")),
        f(&format!(r"{DOCS}\Otros\itti_resumen.pdf")),
    ];
    Index::from_entries(entries).with_roots([DOCS])
}

fn paths(index: &Index, query: &str) -> Vec<String> {
    index
        .search(query, 50)
        .into_iter()
        .map(|h| h.path)
        .collect()
}

#[test]
fn without_roots_search_stays_name_only() {
    let index = Index::from_entries(vec![
        f(&format!(
            r"{DOCS}\Pagos ITTI\Luis Izquierdo - mayo 2025.pdf"
        )),
        f(&format!(r"{DOCS}\Otros\gastos.pdf")),
    ]);
    assert!(
        paths(&index, "itti").is_empty(),
        "sin raíces configuradas no se mira el path"
    );
    assert_eq!(paths(&index, "luis").len(), 1);
}

#[test]
fn with_roots_terms_match_parent_folders_relative_to_the_root() {
    let index = docs_index();
    let hits = paths(&index, "itti");
    assert!(
        hits.iter()
            .any(|p| p.ends_with(r"Luis Izquierdo - mayo 2025.pdf")),
        "luis.pdf dentro de 'Pagos ITTI' debe aparecer: {hits:?}"
    );
    assert!(hits.iter().any(|p| p.ends_with("notas.txt")));
    assert!(
        hits.iter().any(|p| p.ends_with("itti_resumen.pdf")),
        "match literal de nombre: {hits:?}"
    );
    assert!(
        !hits.iter().any(|p| p.ends_with(r"Otros\gastos.pdf")),
        "un archivo sin 'itti' ni en nombre ni en path no debe aparecer: {hits:?}"
    );
}

#[test]
fn terms_can_split_between_name_and_parent_folder() {
    let index = docs_index();
    let hits = paths(&index, "pagos luis");
    assert_eq!(
        hits.first().map(String::as_str),
        Some(r"C:\Users\User\Documents\Pagos ITTI\Luis Izquierdo - mayo 2025.pdf")
    );
    assert_eq!(
        hits.len(),
        1,
        "solo el pdf de Luis bajo Pagos ITTI: {hits:?}"
    );
}

#[test]
fn name_matches_outrank_parent_folder_matches() {
    let index = docs_index();
    let hits = paths(&index, "itti");
    let name_hit = hits
        .iter()
        .position(|p| p.ends_with("itti_resumen.pdf"))
        .expect("itti_resumen.pdf presente");
    let path_hit = hits
        .iter()
        .position(|p| p.ends_with(r"Pagos ITTI\notas.txt"))
        .expect("notas.txt presente");
    assert!(
        name_hit < path_hit,
        "match de nombre debe ir antes que match de carpeta padre: {hits:?}"
    );
}

#[test]
fn ancestors_above_the_root_are_not_matched() {
    let index = docs_index();
    assert!(
        paths(&index, "documents").is_empty(),
        "la raíz misma (Documents) no debe matchear todo"
    );
    assert!(
        paths(&index, "users").is_empty(),
        "ancestros (C:\\Users) no deben matchear todo"
    );
}

#[test]
fn files_directly_under_the_root_have_no_parent_context() {
    let index = docs_index();
    assert_eq!(paths(&index, "suelto"), vec![format!(r"{DOCS}\suelto.pdf")]);
}

#[test]
fn set_roots_replaces_previous_roots_and_normalizes_separators() {
    let mut index = docs_index();
    index.set_roots([r"C:/Users/User/Documents/"]);
    assert!(
        paths(&index, "itti")
            .iter()
            .any(|p| p.ends_with("notas.txt")),
        "raíz con '/' y barra final debe normalizarse igual"
    );

    index.set_roots([r"C:\Users\User\Otros"]);
    assert_eq!(
        paths(&index, "pagos"),
        vec![format!(r"{DOCS}\Pagos ITTI")],
        "solo 'Pagos ITTI' tiene 'pagos' en el nombre; el resto no tiene contexto"
    );
    assert!(paths(&index, "luis").len() == 1);
}

#[test]
fn drive_root_roots_match_parent_folders_directly_under_them() {
    let index =
        Index::from_entries(vec![f(r"C:\proyecto\a.pdf"), f(r"C:\b.pdf")]).with_roots([r"C:\"]);
    assert_eq!(paths(&index, "proyecto"), vec![r"C:\proyecto\a.pdf"]);
    assert!(paths(&index, "b").iter().any(|p| p == r"C:\b.pdf"));
}

#[test]
fn path_context_is_recomputed_for_every_slot_in_a_reused_scratch() {
    // Regresión: el scratch de búsqueda se reutiliza por hilo (rayon map_init);
    // el path del padre debe recalcularse por slot y no quedar pegado al del
    // primer slot que tocó ese hilo.
    let mut entries: Vec<Entry> = Vec::new();
    for i in 0..400 {
        entries.push(f(&format!(r"{DOCS}\suelto_{i:03}.txt")));
    }
    entries.push(f(&format!(r"{DOCS}\pagos itti\objetivo_final.pdf")));
    let index = Index::from_entries(entries).with_roots([DOCS]);
    let hits = paths(&index, "itti");
    assert!(
        hits.iter().any(|p| p.ends_with("objetivo_final.pdf")),
        "el último slot debe matchear por su propia carpeta padre: {hits:?}"
    );
}
