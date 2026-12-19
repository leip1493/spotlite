#![cfg(windows)]

use spotlite_walk::{WalkOptions, is_excluded_dir, walk};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Directorio temporal único con limpieza garantizada en `Drop`.
struct TempTree {
    path: PathBuf,
}

impl TempTree {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "spotlite-walk-{}-{}-{}-{}",
            label,
            std::process::id(),
            nanos,
            n
        ));
        fs::create_dir_all(&path).expect("crear temp dir");
        Self { path }
    }

    /// Ruta absoluta normalizada (sin prefijo `\\?\`) usada como `root` del walk.
    fn root(&self) -> PathBuf {
        let abs = fs::canonicalize(&self.path).expect("canonicalizar raiz");
        let s = abs.to_string_lossy();
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
        let s = if s.len() > 3 {
            s.trim_end_matches('\\')
        } else {
            s
        };
        PathBuf::from(s)
    }

    /// Ruta nativa con prefijo verbatim `\\?\` (para superar 260 chars).
    fn verbatim(&self, rel: &str) -> PathBuf {
        let mut s = format!(r"\\?\{}", self.root().display());
        for part in rel.split(['/', '\\']).filter(|p| !p.is_empty()) {
            s.push('\\');
            s.push_str(part);
        }
        PathBuf::from(s)
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
        // Fallback verbatim (sin canonicalizar, que fallaría si ya no existe) por si
        // quedaron rutas > 260 chars.
        let long = format!(
            r"\\?\{}",
            self.path
                .to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
        );
        let _ = fs::remove_dir_all(&long);
        if self.path.exists() {
            // Restaurar permisos que algún test pudo denegar antes de reintentar.
            let _ = Command::new("cmd")
                .args([
                    "/c",
                    "icacls",
                    &self.path.to_string_lossy(),
                    "/remove:d",
                    "*S-1-1-0",
                    "/T",
                    "/C",
                    "/Q",
                ])
                .output();
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[test]
fn walk_emits_files_and_dirs_below_root_sorted_without_root() {
    let tree = TempTree::new("basic");
    let root = tree.root();
    fs::create_dir_all(root.join("vacío")).unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("sub").join("nota ñandú 🚀.txt"), b"hola mundo").unwrap();
    fs::write(root.join("raíz.txt"), b"12345").unwrap();

    let outcome = walk(&root, &WalkOptions::default());
    assert!(
        outcome.errors.is_empty(),
        "errores inesperados: {:?}",
        outcome.errors
    );

    let paths: Vec<&str> = outcome.entries.iter().map(|e| e.path.as_str()).collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(
        paths, sorted,
        "entries debe estar ordenado por path ascendente"
    );

    let root_s = root.display().to_string();
    let mut expected = vec![
        format!(r"{}\raíz.txt", root_s),
        format!(r"{}\sub", root_s),
        format!(r"{}\sub\nota ñandú 🚀.txt", root_s),
        format!(r"{}\vacío", root_s),
    ];
    expected.sort();
    assert_eq!(paths, expected);
    assert!(!paths.contains(&root_s.as_str()), "root no debe emitirse");

    let by_path = |p: &str| {
        outcome
            .entries
            .iter()
            .find(|e| e.path == p)
            .unwrap_or_else(|| panic!("falta entry {p}"))
    };
    let dir_sub = by_path(&format!(r"{}\sub", root_s));
    assert!(dir_sub.is_dir);
    assert_eq!(dir_sub.size, 0);
    assert_eq!(dir_sub.name, "sub");

    let file = by_path(&format!(r"{}\sub\nota ñandú 🚀.txt", root_s));
    assert!(!file.is_dir);
    assert_eq!(file.size, 10);
    assert_eq!(file.name, "nota ñandú 🚀.txt");

    let root_file = by_path(&format!(r"{}\raíz.txt", root_s));
    assert!(!root_file.is_dir);
    assert_eq!(root_file.size, 5);
    assert_eq!(root_file.name, "raíz.txt");
}

#[test]
fn is_excluded_dir_matches_builtin_list_case_insensitively() {
    for name in [
        "$Recycle.Bin",
        "$recycle.bin",
        "$RECYCLE.BIN",
        "System Volume Information",
        "system volume information",
        "$WinREAgent",
        "config.msi",
        "Config.Msi",
        "$SysReset",
        "windows.old",
        "Windows.old",
    ] {
        assert!(is_excluded_dir(name), "{name} debería estar excluido");
    }
    for name in [
        "Windows",
        "System32",
        "Users",
        "Windows.old.bak",
        "Config",
        "",
    ] {
        assert!(!is_excluded_dir(name), "{name} NO debería estar excluido");
    }
}

#[test]
fn walk_skips_builtin_and_extra_excluded_dirs_entirely() {
    let tree = TempTree::new("excl");
    let root = tree.root();
    fs::create_dir_all(root.join("$Recycle.Bin").join("basura")).unwrap();
    fs::write(
        root.join("$Recycle.Bin").join("basura").join("b.txt"),
        b"no",
    )
    .unwrap();
    fs::create_dir_all(root.join("Windows.old").join("viejo")).unwrap();
    fs::write(root.join("Windows.old").join("viejo").join("v.txt"), b"no").unwrap();
    fs::create_dir_all(root.join("system volume information")).unwrap();
    fs::write(root.join("system volume information").join("s.txt"), b"no").unwrap();
    fs::create_dir_all(root.join("Keep")).unwrap();
    fs::write(root.join("Keep").join("sí.txt"), b"ok").unwrap();
    fs::create_dir_all(root.join("SkipMe")).unwrap();
    fs::write(root.join("SkipMe").join("oculto.txt"), b"no").unwrap();
    fs::create_dir_all(root.join("PorRuta")).unwrap();
    fs::write(root.join("PorRuta").join("oculto2.txt"), b"no").unwrap();

    let root_s = root.display().to_string();
    let opts = WalkOptions {
        extra_excludes: vec!["skipme".to_string(), format!(r"{}\PorRuta", root_s)],
        ..WalkOptions::default()
    };
    let outcome = walk(&root, &opts);
    assert!(outcome.errors.is_empty(), "errores: {:?}", outcome.errors);
    let paths: Vec<&str> = outcome.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![
            format!(r"{}\Keep", root_s),
            format!(r"{}\Keep\sí.txt", root_s),
        ]
    );
}

#[test]
fn walk_respects_max_depth() {
    let tree = TempTree::new("depth");
    let root = tree.root();
    fs::create_dir_all(root.join("a").join("b").join("c")).unwrap();
    fs::write(root.join("f1.txt"), b"1").unwrap();
    fs::write(root.join("a").join("a1.txt"), b"2").unwrap();
    fs::write(root.join("a").join("b").join("b1.txt"), b"3").unwrap();
    fs::write(root.join("a").join("b").join("c").join("c1.txt"), b"4").unwrap();
    let root_s = root.display().to_string();
    let path = |rel: &str| format!(r"{}\{}", root_s, rel);

    let all = walk(&root, &WalkOptions::default());
    assert!(all.errors.is_empty(), "errores: {:?}", all.errors);
    let all_paths: Vec<&str> = all.entries.iter().map(|e| e.path.as_str()).collect();
    let mut expected_all = vec![
        path("f1.txt"),
        path("a"),
        path(r"a\a1.txt"),
        path(r"a\b"),
        path(r"a\b\b1.txt"),
        path(r"a\b\c"),
        path(r"a\b\c\c1.txt"),
    ];
    expected_all.sort();
    assert_eq!(all_paths, expected_all);

    for depth in [0usize, 1, 2, 3] {
        let opts = WalkOptions {
            max_depth: Some(depth),
            ..WalkOptions::default()
        };
        let outcome = walk(&root, &opts);
        assert!(
            outcome.errors.is_empty(),
            "errores (depth {depth}): {:?}",
            outcome.errors
        );
        let mut expected: Vec<String> = expected_all
            .iter()
            .filter(|p| {
                let rel = p.strip_prefix(&format!("{}\\", root_s)).unwrap();
                let d = rel.matches('\\').count() + 1;
                d <= depth
            })
            .cloned()
            .collect();
        expected.sort();
        let got: Vec<&str> = outcome.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(got, expected, "max_depth={depth}");
    }
}

#[test]
fn entry_mtime_is_unix_seconds_and_size_is_exact() {
    let tree = TempTree::new("meta");
    let root = tree.root();
    fs::create_dir_all(root.join("empty")).unwrap();
    let f = root.join("timed.bin");
    fs::write(&f, vec![0u8; 4096]).unwrap();
    let when = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    fs::OpenOptions::new()
        .write(true)
        .open(&f)
        .unwrap()
        .set_modified(when)
        .unwrap();

    let outcome = walk(&root, &WalkOptions::default());
    assert!(outcome.errors.is_empty(), "errores: {:?}", outcome.errors);
    let root_s = root.display().to_string();
    let by_name = |name: &str| {
        outcome
            .entries
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("falta entry {name}"))
    };
    let timed = by_name("timed.bin");
    assert_eq!(timed.path, format!(r"{}\timed.bin", root_s));
    assert_eq!(timed.size, 4096);
    assert_eq!(timed.mtime, 1_600_000_000);

    let empty = by_name("empty");
    assert!(empty.is_dir);
    assert_eq!(empty.path, format!(r"{}\empty", root_s));
    assert_eq!(empty.size, 0);
    // mtime real (año ~2026), no 0.
    assert!(
        empty.mtime > 1_600_000_000,
        "mtime del dir vacío: {}",
        empty.mtime
    );
}

fn icacls(args: &[&str]) -> std::process::Output {
    Command::new("cmd")
        .arg("/c")
        .arg("icacls")
        .args(args)
        .output()
        .expect("ejecutar icacls")
}

#[test]
fn walk_reports_unreadable_directory_error_and_continues() {
    let tree = TempTree::new("denied");
    let root = tree.root();
    let denied = root.join("denied");
    fs::create_dir_all(&denied).unwrap();
    fs::write(denied.join("secreto.txt"), b"no").unwrap();
    fs::create_dir_all(root.join("ok")).unwrap();
    fs::write(root.join("ok").join("visible.txt"), b"hola").unwrap();

    let denied_s = denied.display().to_string();
    let out = icacls(&[&denied_s, "/deny", "*S-1-1-0:(R)"]);
    if !out.status.success() {
        eprintln!(
            "SKIP walk_reports_unreadable_directory_error_and_continues: icacls deny falló: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }

    let outcome = walk(&root, &WalkOptions::default());

    // Restaurar permisos ya mismo para poder limpiar y listar en aserciones.
    let restore = icacls(&[&denied_s, "/remove:d", "*S-1-1-0"]);
    assert!(
        restore.status.success(),
        "no se pudo restaurar ACL: {}",
        String::from_utf8_lossy(&restore.stderr)
    );

    assert!(
        !outcome.errors.is_empty(),
        "debe registrar error al leer denied"
    );
    assert!(
        outcome
            .errors
            .iter()
            .any(|e| e.path.eq_ignore_ascii_case(&denied_s)),
        "errors sin denied ({denied_s}): {:?}",
        outcome.errors
    );
    let root_s = root.display().to_string();
    let paths: Vec<&str> = outcome.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(
        paths.contains(&format!(r"{}\ok\visible.txt", root_s).as_str()),
        "visible.txt debe estar: {paths:?}"
    );
    assert!(
        !paths.iter().any(|p| p.to_lowercase().contains("secreto")),
        "el contenido de denied no debe aparecer: {paths:?}"
    );
    assert!(
        paths.contains(&denied_s.as_str()),
        "el directorio denied debe emitirse como entrada: {paths:?}"
    );
}

#[test]
fn walk_skips_directory_junction_without_following() {
    let target = TempTree::new("jtarget");
    let tree = TempTree::new("junction");
    let root = tree.root();
    let target_root = target.root();
    fs::write(target_root.join("dentro.txt"), b"target").unwrap();
    fs::write(root.join("real.txt"), b"real").unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();

    let link = root.join("junc");
    let out = Command::new("cmd")
        .args([
            "/c",
            "mklink",
            "/J",
            &link.display().to_string(),
            &target_root.display().to_string(),
        ])
        .output()
        .expect("ejecutar mklink");
    if !out.status.success() {
        eprintln!(
            "SKIP walk_skips_directory_junction_without_following: mklink /J falló: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let link2 = root.join("sub").join("junc2");
    let out2 = Command::new("cmd")
        .args([
            "/c",
            "mklink",
            "/J",
            &link2.display().to_string(),
            &target_root.display().to_string(),
        ])
        .output()
        .expect("ejecutar mklink 2");
    assert!(out2.status.success(), "segundo junction falló");

    let outcome = walk(&root, &WalkOptions::default());
    assert!(outcome.errors.is_empty(), "errores: {:?}", outcome.errors);
    let root_s = root.display().to_string();
    let paths: Vec<&str> = outcome.entries.iter().map(|e| e.path.as_str()).collect();
    let mut expected = vec![format!(r"{}\real.txt", root_s), format!(r"{}\sub", root_s)];
    expected.sort();
    assert_eq!(paths, expected, "junctions y su target no deben aparecer");
    assert!(
        !paths.iter().any(|p| {
            let p = p.to_lowercase();
            p.ends_with(r"\junc") || p.ends_with(r"\junc2")
        }),
        "no debe emitirse el junction: {paths:?}"
    );
}

#[test]
fn walk_handles_paths_longer_than_260_chars() {
    let tree = TempTree::new("long");
    let root = tree.root();
    fs::write(root.join("corto.txt"), b"si").unwrap();

    let mut rel = String::new();
    for i in 1..=5 {
        rel.push_str(&format!("capa{:02}_{}", i, "x".repeat(33)));
        rel.push('\\');
    }
    rel.push_str("archivo_final_ñ_🚀.txt");
    let deep_file = tree.verbatim(&rel);
    fs::create_dir_all(deep_file.parent().unwrap()).expect("crear dirs largos");
    fs::write(&deep_file, b"cinco niveles largos").expect("escribir archivo largo");

    let root_s = root.display().to_string();
    let expected_deep = format!(r"{}\{}", root_s, rel);
    assert!(
        expected_deep.chars().count() > 260,
        "la ruta de prueba debe superar 260 chars: {}",
        expected_deep.chars().count()
    );

    let outcome = walk(&root, &WalkOptions::default());
    assert!(outcome.errors.is_empty(), "errores: {:?}", outcome.errors);
    let paths: Vec<&str> = outcome.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths.len(), 7, "5 dirs + 2 archivos: {paths:?}");
    for p in &paths {
        assert!(
            !p.starts_with(r"\\?\"),
            "Entry.path no debe llevar prefijo verbatim: {p}"
        );
        assert!(!p.contains("\\\\?\\"), "prefijo verbatim filtrado: {p}");
    }
    let deep = outcome
        .entries
        .iter()
        .find(|e| e.path == expected_deep)
        .unwrap_or_else(|| panic!("falta archivo largo {expected_deep} en {paths:?}"));
    assert!(!deep.is_dir);
    assert_eq!(deep.size, "cinco niveles largos".len() as u64);
    assert_eq!(deep.name, "archivo_final_ñ_🚀.txt");
}

/// Obtiene el file_id NTFS vía Win32 (`GetFileInformationByHandle`), independiente
/// de la implementación del walker, para contrastar en tests.
fn os_file_index(path: &str) -> u64 {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
        OPEN_EXISTING,
    };
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            0,
        )
    };
    assert_ne!(
        handle,
        INVALID_HANDLE_VALUE,
        "CreateFileW falló para {path}: {}",
        std::io::Error::last_os_error()
    );
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    let err = std::io::Error::last_os_error();
    unsafe {
        CloseHandle(handle);
    }
    assert_ne!(ok, 0, "GetFileInformationByHandle falló: {err}");
    ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64
}

#[test]
fn walk_reports_nonzero_unique_ntfs_file_ids_matching_os() {
    let tree = TempTree::new("fileid");
    let root = tree.root();
    fs::create_dir_all(root.join("dir_a")).unwrap();
    fs::write(root.join("uno.txt"), b"1").unwrap();
    fs::write(root.join("dos.txt"), b"22").unwrap();
    fs::write(root.join("dir_a").join("tres.txt"), b"333").unwrap();

    let outcome = walk(&root, &WalkOptions::default());
    assert!(outcome.errors.is_empty(), "errores: {:?}", outcome.errors);
    assert_eq!(outcome.entries.len(), 4);
    let mut ids = HashSet::new();
    for e in &outcome.entries {
        assert_ne!(e.file_id, 0, "file_id nulo para {}", e.path);
        let os_id = os_file_index(&e.path);
        assert_eq!(
            e.file_id, os_id,
            "file_id no coincide con OS para {}",
            e.path
        );
        assert!(ids.insert(e.file_id), "file_id duplicado {}", e.file_id);
    }

    // Hard link: dos entradas distintas, mismo file_id NTFS.
    let duro = root.join("duro.txt");
    if fs::hard_link(root.join("uno.txt"), &duro).is_ok() {
        let outcome2 = walk(&root, &WalkOptions::default());
        let uno = outcome2
            .entries
            .iter()
            .find(|e| e.name == "uno.txt")
            .expect("uno.txt");
        let duro_e = outcome2
            .entries
            .iter()
            .find(|e| e.name == "duro.txt")
            .expect("duro.txt");
        assert_eq!(
            uno.file_id, duro_e.file_id,
            "hard links deben compartir file_id NTFS"
        );
    }
}

#[test]
fn default_options_match_documented_contract() {
    let o = WalkOptions::default();
    assert!(!o.follow_links);
    assert_eq!(o.max_depth, None);
    assert!(o.extra_excludes.is_empty());
}

#[test]
fn walk_on_missing_root_reports_error_and_no_entries() {
    let tree = TempTree::new("missing");
    let missing = tree.root().join("no_existe");
    let outcome = walk(&missing, &WalkOptions::default());
    assert!(outcome.entries.is_empty(), "entries: {:?}", outcome.entries);
    assert_eq!(outcome.errors.len(), 1, "errors: {:?}", outcome.errors);
    assert_eq!(
        outcome.errors[0].path,
        missing.display().to_string(),
        "el error debe referirse a la ruta del root inexistente"
    );
    assert!(!outcome.errors[0].message.is_empty());
}

fn mklink_junction(link: &std::path::Path, target: &std::path::Path) -> bool {
    Command::new("cmd")
        .args([
            "/c",
            "mklink",
            "/J",
            &link.display().to_string(),
            &target.display().to_string(),
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[test]
fn walk_follows_directory_junction_when_enabled() {
    let target = TempTree::new("fjt");
    let tree = TempTree::new("follow");
    let root = tree.root();
    let target_root = target.root();
    fs::write(target_root.join("dentro.txt"), b"dentro!").unwrap();
    fs::write(root.join("real.txt"), b"real").unwrap();
    let link = root.join("junc");
    if !mklink_junction(&link, &target_root) {
        eprintln!("SKIP walk_follows_directory_junction_when_enabled: mklink /J falló");
        return;
    }
    let opts = WalkOptions {
        follow_links: true,
        ..WalkOptions::default()
    };
    let outcome = walk(&root, &opts);
    assert!(outcome.errors.is_empty(), "errores: {:?}", outcome.errors);
    let root_s = root.display().to_string();
    let mut expected = vec![
        format!(r"{}\real.txt", root_s),
        format!(r"{}\junc", root_s),
        format!(r"{}\junc\dentro.txt", root_s),
    ];
    expected.sort();
    let paths: Vec<&str> = outcome.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, expected);
    let junc = outcome
        .entries
        .iter()
        .find(|e| e.name == "junc")
        .expect("entrada junc");
    assert!(junc.is_dir);
    assert_ne!(junc.file_id, 0);
}

#[test]
fn walk_wide_tree_with_many_directories_is_sorted_and_deterministic() {
    let tree = TempTree::new("wide");
    let root = tree.root();
    // 32 directorios x (4 archivos + 1 subdirectorio con 2 archivos) = 256 entradas, 64 dirs.
    for d in 0..32 {
        let dir = root.join(format!("dir_{d:02}"));
        fs::create_dir_all(&dir).unwrap();
        for f in 0..4 {
            fs::write(
                dir.join(format!("archivo_{f:02}_ñ.txt")),
                format!("{d}-{f}").as_bytes(),
            )
            .unwrap();
        }
        let sub = dir.join(format!("sub_{:02}", (d * 7) % 32));
        fs::create_dir_all(&sub).unwrap();
        for f in 0..2 {
            fs::write(sub.join(format!("hoja_{f}.txt")), b"x").unwrap();
        }
    }

    let first = walk(&root, &WalkOptions::default());
    assert!(first.errors.is_empty(), "errores: {:?}", first.errors);
    let second = walk(&root, &WalkOptions::default());
    assert!(second.errors.is_empty(), "errores: {:?}", second.errors);

    let paths1: Vec<&str> = first.entries.iter().map(|e| e.path.as_str()).collect();
    let paths2: Vec<&str> = second.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths1.len(),
        32 + 32 * 4 + 32 + 32 * 2,
        "conteo: {paths1:?}"
    );
    assert_eq!(
        paths1, paths2,
        "el walk debe ser determinista entre corridas"
    );

    let mut sorted = paths1.clone();
    sorted.sort();
    assert_eq!(
        paths1, sorted,
        "entries debe estar ordenado por path ascendente"
    );

    let unique: HashSet<&str> = paths1.iter().copied().collect();
    assert_eq!(
        unique.len(),
        paths1.len(),
        "no debe haber entradas duplicadas"
    );

    // Verificar aislamiento de subdirectorios por nombre repetido (`sub_XX`).
    let sub_dirs = first
        .entries
        .iter()
        .filter(|e| e.is_dir && e.name.starts_with("sub_"))
        .count();
    assert_eq!(sub_dirs, 32, "debe haber 32 subdirectorios");
}

#[test]
fn walk_follow_links_guards_against_junction_cycles() {
    let tree = TempTree::new("cycle");
    let root = tree.root();
    fs::write(root.join("real.txt"), b"real").unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    let loop_link = root.join("sub").join("loop");
    if !mklink_junction(&loop_link, &root) {
        eprintln!("SKIP walk_follow_links_guards_against_junction_cycles: mklink /J falló");
        return;
    }
    let opts = WalkOptions {
        follow_links: true,
        ..WalkOptions::default()
    };
    let outcome = walk(&root, &opts);
    assert!(outcome.errors.is_empty(), "errores: {:?}", outcome.errors);
    let root_s = root.display().to_string();
    let mut expected = vec![
        format!(r"{}\real.txt", root_s),
        format!(r"{}\sub", root_s),
        format!(r"{}\sub\loop", root_s),
    ];
    expected.sort();
    let paths: Vec<&str> = outcome.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, expected, "el ciclo debe cortarse en loop");
}
