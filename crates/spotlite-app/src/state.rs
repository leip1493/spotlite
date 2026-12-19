//! Estado puro de la UI de Spotlite (sin dependencias de egui).
//!
//! Modela la query actual, los resultados, la selección, la generación de
//! búsqueda (para descartar resultados viejos) y el flag de carga.

use std::sync::Arc;

use spotlite_index::Hit;

#[derive(Debug, Default)]
pub struct AppState {
    query: String,
    hits: Arc<Vec<Hit>>,
    total: usize,
    selected: usize,
    generation: u64,
    loading: bool,
}

impl AppState {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn query(&self) -> &str {
        &self.query
    }
    pub fn hits(&self) -> &[Hit] {
        self.hits.as_slice()
    }
    /// Handle barato a los resultados para dibujarlos sin clonar el Vec en
    /// cada frame (la lista puede tener miles de filas).
    pub fn hits_handle(&self) -> Arc<Vec<Hit>> {
        Arc::clone(&self.hits)
    }
    /// Total de coincidencias del índice para la query vigente (puede ser
    /// mayor que `hits().len()` cuando todavía hay páginas sin cargar).
    pub fn total(&self) -> usize {
        self.total
    }
    pub fn selected(&self) -> usize {
        self.selected
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn loading(&self) -> bool {
        self.loading
    }
    pub fn set_query(&mut self, q: &str) {
        if self.query == q {
            return;
        }
        self.query.clear();
        self.query.push_str(q);
        self.selected = 0;
        self.generation = self.generation.wrapping_add(1);
        if self.query.is_empty() {
            self.hits = Arc::new(Vec::new());
            self.total = 0;
            self.loading = false;
        } else {
            self.loading = true;
        }
    }

    pub fn move_up(&mut self) {
        if self.hits.is_empty() {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected + self.hits.len() - 1) % self.hits.len();
    }

    pub fn move_down(&mut self) {
        if self.hits.is_empty() {
            self.selected = 0;
            return;
        }
        self.selected = (self.selected + 1) % self.hits.len();
    }

    pub fn selected_hit(&self) -> Option<&Hit> {
        self.hits.get(self.selected)
    }

    /// Esc limpia la query si hay texto (`false` = no ocultar); con query
    /// vacía devuelve `true` para que el llamador oculte la ventana.
    pub fn escape(&mut self) -> bool {
        if self.query.is_empty() {
            true
        } else {
            self.set_query("");
            false
        }
    }

    /// Instala resultados de búsqueda si pertenecen a la generación vigente.
    /// Devuelve `true` si se aplicaron (y `false` si eran obsoletos).
    #[cfg(test)]
    pub fn apply_results(&mut self, generation: u64, hits: Vec<Hit>) -> bool {
        let total = hits.len();
        self.apply_results_with_total(generation, hits, total)
    }

    /// Como [`Self::apply_results`], pero conservando el total de
    /// coincidencias reportado por el índice (puede ser mayor que `hits`).
    pub fn apply_results_with_total(
        &mut self,
        generation: u64,
        hits: Vec<Hit>,
        total: usize,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        self.hits = Arc::new(hits);
        self.total = total;
        self.selected = 0;
        self.loading = false;
        true
    }

    /// Instala una página más grande de resultados para la misma query sin
    /// mover la selección (el usuario hizo scroll o bajó desde el último ítem).
    pub fn apply_more_results(&mut self, generation: u64, hits: Vec<Hit>, total: usize) -> bool {
        if generation != self.generation {
            return false;
        }
        self.hits = Arc::new(hits);
        self.total = total;
        if self.hits.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.hits.len() {
            self.selected = self.hits.len() - 1;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spotlite_index::Hit;

    fn hit(name: &str, path: &str) -> Hit {
        Hit {
            score: 10,
            path: path.to_string(),
            name: name.to_string(),
            is_dir: false,
            size: 0,
            mtime: 0,
            file_id: 1,
        }
    }

    fn three_hits() -> Vec<Hit> {
        vec![
            hit("main.rs", r"C:\p\main.rs"),
            hit("lib.rs", r"C:\p\lib.rs"),
            hit("notas.txt", r"C:\p\notas.txt"),
        ]
    }

    fn state_with_hits() -> AppState {
        let mut s = AppState::new();
        s.set_query("rs");
        let generation = s.generation();
        s.apply_results(generation, three_hits());
        s
    }

    #[test]
    fn new_state_is_empty_idle_and_unselected() {
        let s = AppState::new();
        assert_eq!(s.query(), "");
        assert!(s.hits().is_empty());
        assert_eq!(s.selected(), 0);
        assert_eq!(s.generation(), 0);
        assert!(!s.loading());
        assert!(s.selected_hit().is_none());
    }

    #[test]
    fn set_query_updates_text_bumps_generation_and_marks_loading() {
        let mut s = AppState::new();
        s.set_query("main");
        assert_eq!(s.query(), "main");
        assert_eq!(s.generation(), 1);
        assert!(s.loading());
        s.set_query("main.rs");
        assert_eq!(s.query(), "main.rs");
        assert_eq!(s.generation(), 2);
        assert!(s.loading());
    }

    #[test]
    fn set_query_same_text_is_a_noop() {
        let mut s = AppState::new();
        s.set_query("main");
        s.set_query("main");
        assert_eq!(s.generation(), 1);
    }

    #[test]
    fn set_query_resets_selection_to_first_result() {
        let mut s = state_with_hits();
        s.move_down();
        assert_eq!(s.selected(), 1);
        s.set_query("rs2");
        assert_eq!(s.selected(), 0);
    }

    #[test]
    fn set_query_empty_clears_hits_and_loading() {
        let mut s = state_with_hits();
        s.set_query("rsx");
        assert!(s.loading());
        s.set_query("");
        assert_eq!(s.query(), "");
        assert!(s.hits().is_empty());
        assert!(!s.loading());
        assert_eq!(s.selected(), 0);
        assert!(s.selected_hit().is_none());
        assert_eq!(s.generation(), 3);
    }

    #[test]
    fn move_down_advances_and_wraps() {
        let mut s = state_with_hits();
        assert_eq!(s.selected(), 0);
        s.move_down();
        assert_eq!(s.selected(), 1);
        s.move_down();
        assert_eq!(s.selected(), 2);
        s.move_down();
        assert_eq!(s.selected(), 0);
    }

    #[test]
    fn move_up_wraps_from_first_to_last() {
        let mut s = state_with_hits();
        s.move_up();
        assert_eq!(s.selected(), 2);
        s.move_up();
        assert_eq!(s.selected(), 1);
    }

    #[test]
    fn moving_without_hits_keeps_selection_at_zero() {
        let mut s = AppState::new();
        s.move_down();
        s.move_up();
        assert_eq!(s.selected(), 0);
    }

    #[test]
    fn selected_hit_tracks_selection() {
        let mut s = state_with_hits();
        assert_eq!(s.selected_hit().map(|h| h.name.as_str()), Some("main.rs"));
        s.move_down();
        assert_eq!(s.selected_hit().map(|h| h.name.as_str()), Some("lib.rs"));
    }

    #[test]
    fn apply_results_with_current_generation_installs_hits_and_stops_loading() {
        let mut s = AppState::new();
        s.set_query("rs");
        let generation = s.generation();
        let applied = s.apply_results(generation, three_hits());
        assert!(applied);
        assert_eq!(s.hits().len(), 3);
        assert!(!s.loading());
        assert_eq!(s.selected(), 0);
        assert_eq!(s.selected_hit().unwrap().path, r"C:\p\main.rs");
    }

    #[test]
    fn apply_results_from_stale_generation_is_discarded() {
        let mut s = AppState::new();
        s.set_query("r");
        let old_generation = s.generation();
        s.set_query("rs");
        let applied = s.apply_results(old_generation, three_hits());
        assert!(!applied);
        assert!(s.hits().is_empty());
        assert!(s.loading());
    }

    #[test]
    fn apply_results_resets_selection_even_after_navigation() {
        let mut s = state_with_hits();
        s.move_down();
        s.move_down();
        assert_eq!(s.selected(), 2);
        let generation = s.generation();
        let applied = s.apply_results(generation, vec![hit("solo.rs", r"C:\p\solo.rs")]);
        assert!(applied);
        assert_eq!(s.selected(), 0);
        assert_eq!(s.hits().len(), 1);
        assert_eq!(s.selected_hit().unwrap().name, "solo.rs");
    }

    #[test]
    fn apply_empty_results_clears_selection_hit() {
        let mut s = AppState::new();
        s.set_query("zzz");
        let generation = s.generation();
        assert!(s.apply_results(generation, Vec::new()));
        assert!(s.hits().is_empty());
        assert!(s.selected_hit().is_none());
        assert!(!s.loading());
    }

    #[test]
    fn escape_with_text_clears_query_but_does_not_hide() {
        let mut s = state_with_hits();
        assert_eq!(s.query(), "rs");
        let should_hide = s.escape();
        assert!(!should_hide);
        assert_eq!(s.query(), "");
        assert!(s.hits().is_empty());
        assert!(!s.loading());
        assert_eq!(s.selected(), 0);
    }

    #[test]
    fn escape_with_empty_query_requests_hide_without_bumping_generation() {
        let mut s = AppState::new();
        let should_hide = s.escape();
        assert!(should_hide);
        assert_eq!(s.generation(), 0);
        assert_eq!(s.query(), "");
    }

    #[test]
    fn results_arriving_after_escape_are_stale() {
        let mut s = AppState::new();
        s.set_query("rs");
        let generation = s.generation();
        assert!(!s.escape());
        s.set_query("rs");
        let applied = s.apply_results(generation, three_hits());
        assert!(
            !applied,
            "resultados de la generación anterior deben descartarse"
        );
    }

    #[test]
    fn apply_results_with_total_tracks_all_matches_beyond_shown_page() {
        let mut s = AppState::new();
        s.set_query("rs");
        let generation = s.generation();
        assert!(s.apply_results_with_total(generation, three_hits(), 42));
        assert_eq!(s.hits().len(), 3);
        assert_eq!(s.total(), 42);
    }

    #[test]
    fn apply_more_results_preserves_selection_and_updates_total() {
        let mut s = state_with_hits();
        s.move_down();
        s.move_down();
        assert_eq!(s.selected(), 2);
        let generation = s.generation();
        let mut more = three_hits();
        more.push(hit("extra.rs", r"C:\p\extra.rs"));
        assert!(s.apply_more_results(generation, more, 10));
        assert_eq!(s.selected(), 2, "cargar más no debe mover la selección");
        assert_eq!(s.total(), 10);
        assert_eq!(s.hits().len(), 4);
    }

    #[test]
    fn stale_more_results_are_discarded() {
        let mut s = state_with_hits();
        let old = s.generation();
        s.set_query("otra");
        assert!(!s.apply_more_results(old, three_hits(), 99));
        assert_eq!(s.total(), 3, "una página vieja no debe pisar los totales");
    }

    #[test]
    fn hits_handle_points_to_the_same_results_without_reallocating() {
        let s = state_with_hits();
        let a = s.hits_handle();
        let b = s.hits_handle();
        assert!(std::sync::Arc::ptr_eq(&a, &b));
        assert_eq!(a.len(), 3);
    }
}
