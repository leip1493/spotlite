//! Reordenamiento de resultados de búsqueda con frecencia y afinidad aprendidas.

use spotlite_frecency::Frecency;
use spotlite_index::Hit;

/// Recalcula el score de cada resultado con `Frecency::composite` y los ordena
/// de mayor a menor score. Desempate determinista: score descendente, luego
/// `path` ascendente (orden lexicográfico de bytes) y, por estabilidad de
/// `slice::sort_by`, se conserva el orden original ante claves idénticas.
pub fn rerank(mut hits: Vec<Hit>, query: &str, frecency: &Frecency, now: u64) -> Vec<Hit> {
    for hit in &mut hits {
        hit.score = frecency.composite(query, hit.score, &hit.path, now);
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use spotlite_frecency::Frecency;

    const NOW: u64 = 1_700_000_000;
    const TIER: u64 = 1 << 40;

    fn hit(name: &str, path: &str, score: u64) -> Hit {
        Hit {
            score,
            path: path.to_string(),
            name: name.to_string(),
            is_dir: false,
            size: 0,
            mtime: 0,
            file_id: 1,
        }
    }

    fn paths(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|h| h.path.as_str()).collect()
    }

    #[test]
    fn without_frecency_order_and_scores_are_unchanged() {
        let original = vec![
            hit("a.txt", r"C:\p\a.txt", 2 * TIER),
            hit("b.txt", r"C:\p\b.txt", TIER),
            hit("c.txt", r"C:\p\c.txt", 0),
        ];
        let ranked = rerank(original.clone(), "a", &Frecency::default(), NOW);
        assert_eq!(ranked, original);
    }

    #[test]
    fn previous_choice_for_query_lifts_lower_base_tier_to_top() {
        let mut frecency = Frecency::default();
        frecency.record_choice("proyecto", r"C:\p\elegido.txt", NOW - 60);

        let hits = vec![
            hit("mejor.txt", r"C:\p\mejor.txt", 2 * TIER),
            hit("elegido.txt", r"C:\p\elegido.txt", TIER),
            hit("otro.txt", r"C:\p\otro.txt", TIER),
        ];
        let ranked = rerank(hits, "proyecto", &frecency, NOW);

        assert_eq!(
            paths(&ranked),
            vec![r"C:\p\elegido.txt", r"C:\p\mejor.txt", r"C:\p\otro.txt"]
        );
        assert_eq!(
            ranked[0].score,
            frecency.composite("proyecto", TIER, r"C:\p\elegido.txt", NOW)
        );
    }

    #[test]
    fn recent_launch_breaks_ties_within_same_tier() {
        let mut frecency = Frecency::default();
        // Con reloj fijo, un lanzamiento en `NOW` aporta boost en el mismo tier.
        frecency.record_launch(r"C:\p\z-reciente.txt", NOW);

        let hits = vec![
            hit("a.txt", r"C:\p\a.txt", TIER),
            hit("z-reciente.txt", r"C:\p\z-reciente.txt", TIER),
        ];
        let ranked = rerank(hits, "t", &frecency, NOW);

        assert_eq!(paths(&ranked), vec![r"C:\p\z-reciente.txt", r"C:\p\a.txt"]);
        assert!(
            ranked[0].score > ranked[1].score,
            "un lanzamiento reciente debe desempatar dentro del mismo tier"
        );
    }

    #[test]
    fn ranking_is_deterministic_for_fixed_now() {
        let mut frecency = Frecency::default();
        frecency.record_choice("doc", r"C:\p\doc.md", NOW - 3600);
        frecency.record_launch(r"C:\p\doc.md", NOW - 100);

        let hits = vec![
            hit("b.md", r"C:\p\b.md", TIER),
            hit("doc.md", r"C:\p\doc.md", TIER),
            hit("a.md", r"C:\p\a.md", TIER),
        ];
        let first = rerank(hits.clone(), "doc", &frecency, NOW);
        let second = rerank(hits, "doc", &frecency, NOW);
        assert_eq!(first, second);
        assert_eq!(first[0].path, r"C:\p\doc.md");
        // Empate exacto de score entre las otras dos: desempate por path.
        assert_eq!(paths(&first[1..]), vec![r"C:\p\a.md", r"C:\p\b.md"]);
    }
}
