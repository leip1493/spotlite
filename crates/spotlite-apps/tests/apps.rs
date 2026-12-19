//! Tests de integración de `spotlite-apps` con `.lnk` reales y creados.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use spotlite_apps::{AppEntry, AppSource, default_shortcut_roots, enumerate_shortcut_apps};

static TEMP_COUNTER: AtomicU32 = AtomicU32::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "spotlite-apps-test-{}-{}-{}",
            std::process::id(),
            tag,
            id
        ));
        fs::create_dir_all(&path).expect("crear temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn env_root(var: &str, suffix: &str) -> Option<PathBuf> {
    let base = std::env::var_os(var)?;
    if base.is_empty() {
        return None;
    }
    let mut p = PathBuf::from(base);
    for part in suffix.split('\\').filter(|s| !s.is_empty()) {
        p.push(part);
    }
    Some(p)
}

fn collect_lnks(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        if ft.is_dir() {
            collect_lnks(&p, out);
        } else if ft.is_file() {
            let is_lnk = p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
            if is_lnk {
                out.push(p);
            }
        }
    }
}

/// Busca hasta `limit` `.lnk` reales con nombres (stem) distintos en las
/// raíces estándar de esta máquina. Devuelve vacío si no hay ninguno.
fn find_real_lnks(limit: usize) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for root in default_shortcut_roots() {
        collect_lnks(&root, &mut all);
    }
    all.sort();
    let mut picked = Vec::new();
    let mut seen_stems = std::collections::BTreeSet::new();
    for p in all {
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let key = stem.to_lowercase();
        if stem.trim().is_empty() || !seen_stems.insert(key) {
            continue;
        }
        picked.push(p);
        if picked.len() >= limit {
            break;
        }
    }
    picked
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn create_lnk(target: &str, dst: &Path) -> Result<(), String> {
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{Interface, PCWSTR};

    unsafe {
        // Ignorar el HRESULT: si ya estaba inicializado (S_FALSE o
        // RPC_E_CHANGED_MODE) COM sigue utilizable en este hilo.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let target_w = wide(target);
        link.SetPath(PCWSTR(target_w.as_ptr()))
            .map_err(|e| e.to_string())?;
        let persist: IPersistFile = link.cast().map_err(|e| e.to_string())?;
        let dst_w = wide(&dst.to_string_lossy());
        persist
            .Save(PCWSTR(dst_w.as_ptr()), true)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[test]
fn default_shortcut_roots_returns_existing_expected_roots() {
    let roots = default_shortcut_roots();

    assert!(!roots.is_empty(), "debe haber al menos una raíz existente");

    // Todas las raíces devueltas deben existir realmente (política: filtrar).
    for root in &roots {
        assert!(
            root.is_dir(),
            "la raíz devuelta debe existir y ser directorio: {}",
            root.display()
        );
    }

    // Cada variable de entorno estándar cuyo directorio exista debe aparecer.
    let expected = [
        env_root("APPDATA", "Microsoft\\Windows\\Start Menu\\Programs"),
        env_root("PROGRAMDATA", "Microsoft\\Windows\\Start Menu\\Programs"),
        env_root("USERPROFILE", "Desktop"),
        env_root("PUBLIC", "Desktop"),
    ];
    let mut saw_expected = 0;
    for exp in expected.into_iter().flatten() {
        if exp.is_dir() {
            saw_expected += 1;
            assert!(
                roots.contains(&exp),
                "falta la raíz esperada {} en {:?}",
                exp.display(),
                roots
            );
        }
    }
    assert!(
        saw_expected > 0,
        "en esta máquina debería existir al menos una raíz estándar"
    );
}

#[test]
fn enumerates_shortcuts_recursively_with_clean_names() {
    let real = find_real_lnks(3);
    if real.is_empty() {
        eprintln!("SKIP: no se encontraron .lnk reales en el Start Menu/Escritorio");
        return;
    }

    let tmp = TempDir::new("real");
    let dest_dirs = [
        Path::new("Start Menu").join("Programs"),
        Path::new("Start Menu").join("Programs").join("Sub Carpeta"),
        Path::new("Desktop").to_path_buf(),
    ];
    for (i, src) in real.iter().enumerate() {
        let dir = tmp.path().join(&dest_dirs[i % dest_dirs.len()]);
        fs::create_dir_all(&dir).unwrap();
        let name = src.file_name().unwrap();
        fs::copy(src, dir.join(name)).unwrap();
    }

    let apps = enumerate_shortcut_apps(&[tmp.path().to_path_buf()]);
    assert_eq!(apps.len(), real.len(), "apps: {apps:?}");

    for app in &apps {
        assert!(!app.name.is_empty());
        assert!(
            !app.name.to_lowercase().ends_with(".lnk"),
            "el nombre visible no debe conservar .lnk: {}",
            app.name
        );
        assert!(app.shortcut_path.to_lowercase().ends_with(".lnk"));
        assert!(matches!(
            app.source,
            AppSource::StartMenu | AppSource::Desktop
        ));
    }
    for src in &real {
        let stem = src.file_stem().unwrap().to_str().unwrap().to_string();
        assert!(
            apps.iter().any(|a| a.name == stem),
            "falta el nombre {stem} en {:?}",
            apps.iter().map(|a| &a.name).collect::<Vec<_>>()
        );
    }
}

#[test]
fn ignores_non_lnk_files_and_empty_names() {
    let tmp = TempDir::new("ignore");
    let root = tmp.path().join("Start Menu").join("Programs");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("notas.txt"), "hola").unwrap();
    fs::write(root.join("acceso.url"), "[InternetShortcut]").unwrap();
    fs::write(root.join("desktop.ini"), "[.ShellClassInfo]").unwrap();
    // Names que no producen un nombre visible válido.
    fs::write(root.join(".lnk"), b"x").unwrap();
    fs::write(root.join(" .lnk"), b"x").unwrap();

    #[cfg(windows)]
    create_lnk(r"C:\Windows\System32\notepad.exe", &root.join("Valida.lnk")).unwrap();

    let apps = enumerate_shortcut_apps(&[tmp.path().to_path_buf()]);
    #[cfg(windows)]
    {
        assert_eq!(apps.len(), 1, "apps: {apps:?}");
        assert_eq!(apps[0].name, "Valida");
    }
    #[cfg(not(windows))]
    assert!(apps.is_empty());
}

#[test]
fn accepts_uppercase_lnk_extension_and_classifies_source() {
    #[cfg(windows)]
    {
        let tmp = TempDir::new("upper");
        let desktop = tmp.path().join("Desktop");
        let start = tmp.path().join("Start Menu").join("Programs");
        fs::create_dir_all(&desktop).unwrap();
        fs::create_dir_all(&start).unwrap();
        create_lnk(
            r"C:\Windows\System32\notepad.exe",
            &desktop.join("Upper.LNK"),
        )
        .unwrap();
        create_lnk(r"C:\Windows\System32\calc.exe", &start.join("Calc.lnk")).unwrap();

        let apps = enumerate_shortcut_apps(&[tmp.path().to_path_buf()]);
        assert_eq!(apps.len(), 2, "apps: {apps:?}");
        let upper = apps.iter().find(|a| a.name == "Upper").expect("Upper");
        assert_eq!(upper.source, AppSource::Desktop);
        let calc = apps.iter().find(|a| a.name == "Calc").expect("Calc");
        assert_eq!(calc.source, AppSource::StartMenu);
    }
}

#[test]
fn missing_root_returns_empty_without_panic() {
    let tmp = TempDir::new("missing");
    let missing = tmp.path().join("no-existe");
    let apps = enumerate_shortcut_apps(&[missing]);
    assert!(apps.is_empty());
}

#[test]
fn resolves_target_of_created_shortcut() {
    #[cfg(windows)]
    {
        let tmp = TempDir::new("target");
        let root = tmp.path().join("Start Menu").join("Programs");
        fs::create_dir_all(&root).unwrap();
        let target = r"C:\Windows\System32\notepad.exe";
        create_lnk(target, &root.join("Bloc de Notas.lnk")).unwrap();

        let apps = enumerate_shortcut_apps(&[tmp.path().to_path_buf()]);
        assert_eq!(apps.len(), 1, "apps: {apps:?}");
        let got = apps[0].target.as_deref().expect("target resuelto");
        assert!(
            got.eq_ignore_ascii_case(target),
            "target esperado {target}, obtenido {got}"
        );
    }
}

#[test]
fn corrupt_lnk_gets_none_target_without_breaking_enumeration() {
    let tmp = TempDir::new("corrupt");
    let root = tmp.path().join("Start Menu").join("Programs");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("Roto.lnk"), b"esto no es un shell link").unwrap();
    #[cfg(windows)]
    create_lnk(r"C:\Windows\System32\notepad.exe", &root.join("Sano.lnk")).unwrap();

    let apps = enumerate_shortcut_apps(&[tmp.path().to_path_buf()]);
    #[cfg(windows)]
    {
        assert_eq!(apps.len(), 2, "apps: {apps:?}");
        let roto = apps.iter().find(|a| a.name == "Roto").expect("Roto");
        assert_eq!(roto.target, None);
        let sano = apps.iter().find(|a| a.name == "Sano").expect("Sano");
        assert!(sano.target.is_some());
    }
    #[cfg(not(windows))]
    assert!(apps.iter().all(|a| a.target.is_none()));
}

#[test]
fn dedupes_by_name_and_target_and_sorts_deterministically() {
    #[cfg(windows)]
    {
        let tmp = TempDir::new("dedupe");
        let start = tmp.path().join("Start Menu").join("Programs");
        let desktop = tmp.path().join("Desktop");
        fs::create_dir_all(&start).unwrap();
        fs::create_dir_all(&desktop).unwrap();

        let notepad = r"C:\Windows\System32\notepad.exe";
        let calc = r"C:\Windows\System32\calc.exe";
        create_lnk(notepad, &start.join("Alpha.lnk")).unwrap();
        create_lnk(notepad, &desktop.join("Alpha.lnk")).unwrap(); // duplicado
        create_lnk(notepad, &start.join("Beta.lnk")).unwrap();
        create_lnk(calc, &desktop.join("Beta.lnk")).unwrap(); // mismo nombre, distinto target
        create_lnk(notepad, &start.join("Zeta.lnk")).unwrap();

        let root = tmp.path().to_path_buf();
        let apps = enumerate_shortcut_apps(std::slice::from_ref(&root));
        let again = enumerate_shortcut_apps(std::slice::from_ref(&root));
        assert_eq!(apps, again, "el orden debe ser determinista");

        assert_eq!(apps.len(), 4, "apps: {apps:?}");
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "Beta", "Beta", "Zeta"]);

        // Dedupe: el ganador es la ruta lexicográficamente menor (Desktop).
        let alpha = &apps[0];
        assert!(
            alpha.shortcut_path.contains("Desktop"),
            "ganador inesperado: {}",
            alpha.shortcut_path
        );

        // Los dos Beta tienen targets distintos y se ordenan por ruta asc.
        let betas: Vec<&AppEntry> = apps.iter().filter(|a| a.name == "Beta").collect();
        assert_ne!(betas[0].target, betas[1].target);
        assert!(betas[0].shortcut_path < betas[1].shortcut_path);

        // Orden global por (name, shortcut_path).
        let mut sorted = apps.clone();
        sorted.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.shortcut_path.cmp(&b.shortcut_path))
        });
        assert_eq!(apps, sorted);
    }
}

#[test]
fn to_entry_produces_clean_index_entry_with_file_metadata() {
    let tmp = TempDir::new("to-entry");
    let root = tmp.path().join("Start Menu").join("Programs");
    fs::create_dir_all(&root).unwrap();
    #[cfg(windows)]
    let lnk_path = root.join("Mi App.lnk");
    #[cfg(windows)]
    create_lnk(r"C:\Windows\System32\notepad.exe", &lnk_path).unwrap();

    #[cfg(windows)]
    {
        let apps = enumerate_shortcut_apps(&[tmp.path().to_path_buf()]);
        let app = apps.iter().find(|a| a.name == "Mi App").expect("Mi App");
        let meta = fs::metadata(&app.shortcut_path).unwrap();
        let expected_mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let entry = spotlite_apps::entry_for_shortcut(app);
        assert_eq!(entry, app.to_entry());
        assert_eq!(entry.path, app.shortcut_path);
        assert_eq!(entry.name, "Mi App");
        assert!(!entry.is_dir);
        assert_eq!(entry.size, meta.len());
        assert_eq!(entry.mtime, expected_mtime);
        assert_eq!(entry.file_id, 0);
    }

    // Ruta inexistente: size/mtime 0, sin panic.
    let ghost = AppEntry {
        name: "Fantasma".to_string(),
        shortcut_path: tmp
            .path()
            .join("no-existe.lnk")
            .to_string_lossy()
            .into_owned(),
        target: None,
        source: AppSource::StartMenu,
    };
    let entry = spotlite_apps::entry_for_shortcut(&ghost);
    assert_eq!(entry.path, ghost.shortcut_path);
    assert_eq!(entry.name, "Fantasma");
    assert!(!entry.is_dir);
    assert_eq!(entry.size, 0);
    assert_eq!(entry.mtime, 0);
    assert_eq!(entry.file_id, 0);
    assert_eq!(entry, ghost.to_entry());

    // UWP (shell:AppsFolder\...) tampoco existe como archivo → 0/0.
    let uwp = AppEntry {
        name: "Calculadora".to_string(),
        shortcut_path: r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"
            .to_string(),
        target: Some("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".to_string()),
        source: AppSource::Uwp,
    };
    let entry = uwp.to_entry();
    assert_eq!(entry.name, "Calculadora");
    assert_eq!(entry.path, uwp.shortcut_path);
    assert_eq!(entry.size, 0);
    assert_eq!(entry.mtime, 0);
}

#[test]
fn enumerates_real_system_apps_without_lnk_suffix() {
    let roots = default_shortcut_roots();
    let apps = enumerate_shortcut_apps(&roots);
    eprintln!(
        "spotlite-apps: {} apps desde {} raíces reales",
        apps.len(),
        roots.len()
    );
    assert!(
        !apps.is_empty(),
        "el sistema real debería tener apps en Start Menu/Escritorio"
    );
    for app in &apps {
        assert!(!app.name.is_empty());
        assert!(
            !app.name.to_lowercase().ends_with(".lnk"),
            "nombre con .lnk: {}",
            app.name
        );
        assert!(
            app.shortcut_path.to_lowercase().ends_with(".lnk"),
            "shortcut_path no es .lnk: {}",
            app.shortcut_path
        );
        assert!(matches!(
            app.source,
            AppSource::StartMenu | AppSource::Desktop
        ));
    }
    let any_target = apps.iter().filter(|a| a.target.is_some()).count();
    eprintln!("spotlite-apps: {any_target} apps con target resuelto");
    assert!(
        any_target > 0,
        "se esperaba resolver el target de al menos un .lnk real"
    );

    let mut sorted = apps.clone();
    sorted.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.shortcut_path.cmp(&b.shortcut_path))
    });
    assert_eq!(apps, sorted);

    // No debe haber duplicados por (nombre, target) normalizados.
    let mut keys = std::collections::HashSet::new();
    for a in &apps {
        let key = (
            a.name.to_lowercase(),
            a.target.as_ref().map(|t| t.to_lowercase()),
        );
        assert!(keys.insert(key), "duplicado no deduplicado: {a:?}");
    }
}

#[test]
fn enumerate_uwp_apps_returns_shell_appsfolder_entries() {
    let apps = spotlite_apps::enumerate_uwp_apps();
    eprintln!("spotlite-apps: {} apps UWP/AppsFolder", apps.len());
    for app in apps.iter().take(5) {
        eprintln!(
            "  uwp: name={:?} path={:?} target={:?}",
            app.name, app.shortcut_path, app.target
        );
    }
    assert!(
        !apps.is_empty(),
        "en esta máquina shell:AppsFolder debería devolver apps"
    );
    for app in &apps {
        assert_eq!(app.source, AppSource::Uwp);
        assert!(!app.name.is_empty(), "nombre vacío: {app:?}");
        assert!(
            app.shortcut_path.starts_with("shell:AppsFolder\\"),
            "shortcut_path inesperado: {}",
            app.shortcut_path
        );
        assert!(
            !app.shortcut_path["shell:AppsFolder\\".len()..].is_empty(),
            "id vacío: {app:?}"
        );
        assert!(app.target.is_some(), "target debe ser Some: {app:?}");
    }

    let mut sorted = apps.clone();
    sorted.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.shortcut_path.cmp(&b.shortcut_path))
    });
    assert_eq!(apps, sorted, "orden determinista por name, shortcut_path");

    let mut seen = std::collections::HashSet::new();
    for a in &apps {
        assert!(
            seen.insert(a.shortcut_path.clone()),
            "shortcut_path duplicado: {}",
            a.shortcut_path
        );
    }
}

#[test]
fn does_not_follow_junction_directories() {
    #[cfg(windows)]
    {
        let tmp = TempDir::new("junction");
        let real = tmp.path().join("Start Menu").join("Programs").join("Real");
        fs::create_dir_all(&real).unwrap();
        create_lnk(r"C:\Windows\System32\notepad.exe", &real.join("Dentro.lnk")).unwrap();

        let root = tmp.path().join("root");
        fs::create_dir_all(&root).unwrap();
        let junction = root.join("Acceso");
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&real)
            .output();
        let created = output.as_ref().is_ok_and(|o| o.status.success());
        if !created {
            eprintln!("SKIP: no se pudo crear la junction en este entorno");
            return;
        }

        let apps = enumerate_shortcut_apps(std::slice::from_ref(&root));
        assert!(
            apps.is_empty(),
            "no debe seguir junctions/reparse points: {apps:?}"
        );
    }
}

#[test]
fn default_shortcut_roots_does_not_return_duplicates() {
    let roots = default_shortcut_roots();
    let mut seen = std::collections::BTreeSet::new();
    for r in &roots {
        assert!(seen.insert(r.clone()), "raíz duplicada: {}", r.display());
    }
}
