//! Recetas deterministas del MVP: comandos personalizados desde
//! `commands.txt` (`Nombre | comando`) con placeholders del elemento
//! seleccionado. Sin shell implícito: se ejecuta exactamente lo escrito,
//! previa confirmación en la UI.

use std::path::Path;

/// Límites duros para recetas escritas por el usuario.
pub const MAX_COMMANDS: usize = 64;
pub const MAX_NAME_LEN: usize = 80;
pub const MAX_TEMPLATE_LEN: usize = 1024;
pub const MAX_COMMANDS_FILE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomCommand {
    pub name: String,
    pub template: String,
}

/// Resultado de parsear `commands.txt`: recetas válidas y avisos de líneas
/// rechazadas para que la UI/log los muestren en vez de ignorarlos en silencio.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandParseReport {
    pub commands: Vec<CustomCommand>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct ActionTarget<'a> {
    pub path: &'a str,
    pub name: &'a str,
    pub is_dir: bool,
}

/// Parsea `commands.txt` con límites y reporte de errores por línea.
pub fn parse_commands_report(text: &str) -> CommandParseReport {
    let mut report = CommandParseReport::default();
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, template)) = line.split_once('|') else {
            report.errors.push(format!(
                "línea {line_no}: falta '|' (formato Nombre | comando)"
            ));
            continue;
        };
        let name = name.trim();
        let template = template.trim();
        if name.is_empty() || template.is_empty() {
            report
                .errors
                .push(format!("línea {line_no}: nombre o comando vacío"));
            continue;
        }
        if name.chars().count() > MAX_NAME_LEN {
            report.errors.push(format!(
                "línea {line_no}: nombre demasiado largo (máximo {MAX_NAME_LEN} caracteres)"
            ));
            continue;
        }
        if template.chars().count() > MAX_TEMPLATE_LEN {
            report.errors.push(format!(
                "línea {line_no}: comando demasiado largo (máximo {MAX_TEMPLATE_LEN} caracteres)"
            ));
            continue;
        }
        if report.commands.len() >= MAX_COMMANDS {
            report.errors.push(format!(
                "límite máximo de {MAX_COMMANDS} recetas alcanzado; se ignoran las restantes"
            ));
            break;
        }
        report.commands.push(CustomCommand {
            name: name.to_string(),
            template: template.to_string(),
        });
    }
    report
}

/// Carga `commands.txt` con tope de tamaño y reporte de errores (archivo
/// ausente = vacío sin error).
pub fn load_commands_report(path: &Path) -> CommandParseReport {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return CommandParseReport::default(),
        Err(e) => {
            return CommandParseReport {
                commands: Vec::new(),
                errors: vec![format!("no se pudo leer {}: {e}", path.display())],
            };
        }
    };
    if meta.len() > MAX_COMMANDS_FILE_BYTES {
        return CommandParseReport {
            commands: Vec::new(),
            errors: vec![format!(
                "{} supera el máximo de {} KiB para recetas",
                path.display(),
                MAX_COMMANDS_FILE_BYTES / 1024
            )],
        };
    }
    match std::fs::read_to_string(path) {
        Ok(text) => parse_commands_report(&text),
        Err(e) => CommandParseReport {
            commands: Vec::new(),
            errors: vec![format!("no se pudo leer {}: {e}", path.display())],
        },
    }
}

pub fn command_parent_dir(path: &str) -> String {
    match path.rfind(['\\', '/']) {
        Some(idx) if idx > 2 => path[..idx].to_string(),
        Some(idx) if idx == 2 && path.as_bytes()[1] == b':' => path[..=idx].to_string(),
        _ => path.to_string(),
    }
}

impl CustomCommand {
    /// Reemplaza `{path}`, `{parent}`, `{name}`, `{stem}` y `{ext}`.
    ///
    /// Cada valor se entrecomilla como un único argumento de `cmd` y se
    /// rechazan valores con comillas, `%`, NUL o saltos de línea: los
    /// placeholders no pueden romper el comando ni inyectar shell. No hace
    /// falta escribir comillas alrededor del placeholder en la plantilla.
    pub fn expand(&self, target: &ActionTarget) -> Result<String, String> {
        let parent = command_parent_dir(target.path);
        let (stem, ext) = if target.is_dir {
            (target.name.to_string(), String::new())
        } else {
            match target.name.rfind('.') {
                Some(idx) if idx > 0 => (
                    target.name[..idx].to_string(),
                    target.name[idx + 1..].to_string(),
                ),
                _ => (target.name.to_string(), String::new()),
            }
        };
        let path = quote_cmd_value("path", target.path)?;
        let parent = quote_cmd_value("parent", &parent)?;
        let name = quote_cmd_value("name", target.name)?;
        let stem = quote_cmd_value("stem", &stem)?;
        let ext = quote_cmd_value("ext", &ext)?;

        let mut out = String::with_capacity(self.template.len() + 64);
        let mut rest = self.template.as_str();
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let Some(end) = after.find('}') else {
                out.push_str(&rest[start..]);
                return Ok(out);
            };
            let key = &after[..end];
            match key {
                "path" => out.push_str(&path),
                "parent" => out.push_str(&parent),
                "name" => out.push_str(&name),
                "stem" => out.push_str(&stem),
                "ext" => out.push_str(&ext),
                _ => {
                    out.push('{');
                    out.push_str(key);
                    out.push('}');
                }
            }
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }
}

fn quote_cmd_value(label: &str, value: &str) -> Result<String, String> {
    if value
        .bytes()
        .any(|b| matches!(b, b'"' | b'\r' | b'\n' | b'\0'))
        || value.contains('%')
    {
        return Err(format!(
            "el valor de {{{label}}} contiene comillas, '%' o caracteres de control y no se puede pasar a cmd de forma segura"
        ));
    }
    Ok(format!("\"{value}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lines_ignoring_comments_and_malformed() {
        let cmds = parse_commands_report(
            "# recetas\nAbrir en VS Code | code {path}\n\nmalformada\n | vacio\nSolo nombre | echo {name}\n",
        )
        .commands;
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].name, "Abrir en VS Code");
        assert_eq!(cmds[0].template, "code {path}");
        assert_eq!(cmds[1].name, "Solo nombre");
    }

    #[test]
    fn expands_placeholders_for_file() {
        let cmd = CustomCommand {
            name: "x".into(),
            template: "tool --file {path} --dir {parent} --stem {stem} --ext {ext} --name {name}"
                .into(),
        };
        let target = ActionTarget {
            path: r"C:\Users\User\pagos\factura 2025.pdf",
            name: "factura 2025.pdf",
            is_dir: false,
        };
        let out = cmd.expand(&target).unwrap();
        assert_eq!(
            out,
            r#"tool --file "C:\Users\User\pagos\factura 2025.pdf" --dir "C:\Users\User\pagos" --stem "factura 2025" --ext "pdf" --name "factura 2025.pdf""#
        );
    }

    #[test]
    fn expands_placeholders_for_dir() {
        let cmd = CustomCommand {
            name: "terminal".into(),
            template: "wt -d {path}".into(),
        };
        let target = ActionTarget {
            path: r"C:\Users\User\Documents",
            name: "Documents",
            is_dir: true,
        };
        assert_eq!(
            cmd.expand(&target).unwrap(),
            r#"wt -d "C:\Users\User\Documents""#
        );
    }

    #[test]
    fn expansion_rejects_unsafe_values_and_quotes_metacharacters() {
        let cmd = CustomCommand {
            name: "x".into(),
            template: "tool {path} {name}".into(),
        };
        let target = ActionTarget {
            path: r"C:\a&b|calc\100%.txt",
            name: "100%.txt",
            is_dir: false,
        };
        assert!(cmd.expand(&target).is_err());

        let target = ActionTarget {
            path: r"C:\a&b|calc\nota 1.txt",
            name: "nota 1.txt",
            is_dir: false,
        };
        let expanded = cmd.expand(&target).unwrap();
        assert_eq!(expanded, r#"tool "C:\a&b|calc\nota 1.txt" "nota 1.txt""#);

        let target = ActionTarget {
            path: "C:\\bad\"quote.txt",
            name: "bad\"quote.txt",
            is_dir: false,
        };
        assert!(cmd.expand(&target).is_err());
    }

    #[test]
    fn report_limits_commands_and_malformed_lines() {
        let mut text = String::from("sin separador\n");
        for i in 0..(MAX_COMMANDS + 3) {
            text.push_str(&format!("Receta {i} | echo {i}\n"));
        }
        let report = parse_commands_report(&text);
        assert_eq!(report.commands.len(), MAX_COMMANDS);
        assert!(report.errors.iter().any(|e| e.contains("máximo")));
        assert!(report.errors.iter().any(|e| e.contains("falta '|'")));

        let too_long = format!("Larga | {}", "x".repeat(MAX_TEMPLATE_LEN + 1));
        let report = parse_commands_report(&too_long);
        assert!(report.commands.is_empty());
        assert!(report.errors.iter().any(|e| e.contains("largo")));

        let long_name = format!("{} | echo hi", "n".repeat(MAX_NAME_LEN + 1));
        let report = parse_commands_report(&long_name);
        assert!(report.commands.is_empty());
        assert!(report.errors.iter().any(|e| e.contains("largo")));
    }

    #[test]
    fn load_missing_file_is_empty() {
        let report = load_commands_report(Path::new(r"C:\ruta\que\no\existe\commands.txt"));
        assert!(report.commands.is_empty());
        assert!(report.errors.is_empty());
    }
}
