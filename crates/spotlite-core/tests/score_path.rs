//! Scoring con contexto de directorio padre (VS10): un término puede matchear
//! el nombre o, si no aparece literalmente en él, el path relativo del padre.
//! Orden de tiers por término: nombre exacto > prefijo > subcadena >
//! path (prefijo de componente) > path (subcadena) > fuzzy de nombre.

use spotlite_core::query::parse;
use spotlite_core::score::{score, score_in};

#[test]
fn path_term_scores_between_name_matches_and_fuzzy() {
    let q = parse("itti");
    let name_prefix = score_in(&q, "itti_factura.pdf", None, false).expect("prefijo de nombre");
    let path_prefix = score_in(&q, "gastos.pdf", Some(r"itti\facturas"), false)
        .expect("componente de dir empieza con el término");
    let path_sub =
        score_in(&q, "gastos.pdf", Some("pagos itti"), false).expect("subcadena en el dir padre");
    let name_fuzzy = score_in(&q, "mi_ticket_tipo_1.txt", None, false).expect("fuzzy de nombre");

    assert!(
        name_prefix > path_prefix,
        "nombre literal debe superar a path: {name_prefix} vs {path_prefix}"
    );
    assert!(
        path_prefix > path_sub,
        "prefijo de componente debe superar a subcadena en path: {path_prefix} vs {path_sub}"
    );
    assert!(
        path_sub > name_fuzzy,
        "path literal debe superar a fuzzy de nombre: {path_sub} vs {name_fuzzy}"
    );
}

#[test]
fn term_absent_from_name_and_path_does_not_match() {
    let q = parse("itti");
    assert!(score_in(&q, "gastos.pdf", None, false).is_none());
    assert!(score_in(&q, "gastos.pdf", Some("otros\\docs"), false).is_none());
}

#[test]
fn terms_can_split_between_name_and_parent_path() {
    let q = parse("pagos luis");
    let split = score_in(&q, "luis_izquierdo.pdf", Some("pagos itti"), false)
        .expect("pagos por path + luis por nombre");
    let all_name =
        score_in(&q, "pagos luis_izquierdo.pdf", None, false).expect("ambos términos en el nombre");
    assert!(
        all_name > split,
        "todos los términos en el nombre deben superar al split: {all_name} vs {split}"
    );
    assert!(
        score_in(&q, "luis_izquierdo.pdf", Some("otros"), false).is_none(),
        "sin 'pagos' ni en nombre ni en path no matchea"
    );
}

#[test]
fn empty_parent_path_contributes_nothing() {
    let q = parse("itti");
    assert!(score_in(&q, "gastos.pdf", Some(""), false).is_none());
}

#[test]
fn score_without_path_info_matches_name_only_score() {
    let cases = [
        ("itti", "itti_factura.pdf", false),
        ("itti", "mi_ticket_tipo_1.txt", false),
        ("ext:pdf luis", "luis_izquierdo.pdf", false),
        ("dir: spot", "spotlite", true),
        ("^car carta", "carta poder.pdf", false),
    ];
    for (query, name, is_dir) in cases {
        let q = parse(query);
        assert_eq!(
            score_in(&q, name, None, is_dir),
            score(&q, name, is_dir),
            "paridad para query={query:?} name={name:?}"
        );
    }
}

#[test]
fn path_matching_respects_filters_dir_and_ext() {
    let pdf_it = parse("ext:pdf itti");
    assert!(score_in(&pdf_it, "gastos.pdf", Some("pagos itti"), false).is_some());
    assert!(score_in(&pdf_it, "gastos.txt", Some("pagos itti"), false).is_none());
    assert!(score_in(&pdf_it, "gastos.pdf", Some("otros"), false).is_none());

    let dirs = parse("dir: itti");
    assert!(
        score_in(&dirs, "documentos", Some("itti"), true).is_some(),
        "dir-only permite matchear el término por path"
    );
    assert!(score_in(&dirs, "documentos", Some("itti"), false).is_none());
}

#[test]
fn explicit_operators_and_excludes_stay_on_the_name() {
    let literal = parse("'luis");
    assert!(
        score_in(&literal, "gastos.pdf", Some("luis"), false).is_none(),
        "'literal exige subcadena en el nombre"
    );
    let prefix = parse("^luis");
    assert!(
        score_in(&prefix, "gastos.pdf", Some("luis"), false).is_none(),
        "^prefijo exige prefijo del nombre"
    );
    let excluded = parse("!itti gastos");
    assert!(
        score_in(&excluded, "gastos.pdf", Some("itti"), false).is_some(),
        "!excluir mira solo el nombre, no el dir padre"
    );
    assert!(score_in(&excluded, "gastos itti.pdf", Some("itti"), false).is_none());
}
