#![cfg_attr(not(test), forbid(unsafe_code))]

//! Lógica pura del actualizador de Spotlite: manifiesto de release, comparación
//! de versiones SemVer simplificada y SHA-256 propio. Sin Win32 ni red; la
//! descarga y el reemplazo de binarios viven en otros crates.

use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::fmt;

/// URL por defecto del manifiesto de la última release publicada.
pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/leip1493/spotlite/releases/latest/download/latest.json";

/// Hosts permitidos para el manifiesto, la URL inicial y cada redirección.
pub const ALLOWED_UPDATE_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Límite de bytes que se conservan de las notas al parsear el manifiesto.
pub const MAX_NOTES_BYTES: usize = 64 * 1024;

/// Máximo de líneas que se muestran de las notas de una release.
pub const MAX_NOTES_DISPLAY_LINES: usize = 400;

/// Máximo de caracteres (Unicode) que se muestran de las notas de una release.
pub const MAX_NOTES_DISPLAY_CHARS: usize = 16 * 1024;

/// URL validada contra la allowlist de hosts del actualizador.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    /// Host normalizado a minúsculas, sin esquema ni puerto.
    pub host: String,
    /// Ruta y query de la URL; siempre empieza con `/`.
    pub path_and_query: String,
}

/// Recurso descargable con su hash esperado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAsset {
    pub url: String,
    pub sha256: String,
}

/// Manifiesto de actualización publicado junto a cada release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateManifest {
    pub version: String,
    pub tag: String,
    pub notes: String,
    pub exe: UpdateAsset,
    pub cli: UpdateAsset,
    pub zip: Option<UpdateAsset>,
}

/// Errores de parseo, validación o comparación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    Json(String),
    MissingField(&'static str),
    EmptyField(&'static str),
    InvalidUrl(&'static str),
    InvalidSha256(&'static str),
    InvalidVersion(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Json(detalle) => write!(f, "JSON inválido: {detalle}"),
            UpdateError::MissingField(campo) => {
                write!(f, "falta el campo obligatorio '{campo}' en el manifiesto")
            }
            UpdateError::EmptyField(campo) => {
                write!(f, "el campo '{campo}' no puede estar vacío")
            }
            UpdateError::InvalidUrl(campo) => write!(
                f,
                "URL inválida en '{campo}': debe usar https:// con un host permitido, sin espacios ni credenciales"
            ),
            UpdateError::InvalidSha256(campo) => write!(
                f,
                "SHA-256 inválido en '{campo}': se esperan 64 caracteres hexadecimales"
            ),
            UpdateError::InvalidVersion(version) => {
                write!(f, "versión o tag inválido: '{version}'")
            }
        }
    }
}

impl std::error::Error for UpdateError {}

/// Indica si `host` coincide exactamente (sin distinguir mayúsculas) con alguno
/// de los hosts permitidos.
pub fn is_allowed_update_host(host: &str) -> bool {
    ALLOWED_UPDATE_HOSTS
        .iter()
        .any(|permitido| host.eq_ignore_ascii_case(permitido))
}

/// Valida una URL del actualizador y devuelve host y ruta normalizados.
///
/// Requisitos: esquema `https://` exacto, sin espacios ni caracteres de
/// control, sin `@`, sin `\`, sin puerto en la autoridad y host presente en
/// [`ALLOWED_UPDATE_HOSTS`]. Se usa tanto para la URL inicial como para cada
/// redirección.
pub fn validate_update_url(url: &str) -> Result<ParsedUrl, UpdateError> {
    let invalida = || UpdateError::InvalidUrl("url");

    let resto = url.strip_prefix("https://").ok_or_else(invalida)?;
    if resto.is_empty()
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
        || url.contains('\\')
        || url.contains('@')
    {
        return Err(invalida());
    }

    let (authority, path_and_query) = match resto.find('/') {
        Some(pos) => (&resto[..pos], &resto[pos..]),
        None => (resto, "/"),
    };
    if authority.is_empty() || authority.contains(':') {
        return Err(invalida());
    }

    let host = authority.to_ascii_lowercase();
    if !is_allowed_update_host(&host) {
        return Err(invalida());
    }

    Ok(ParsedUrl {
        host,
        path_and_query: path_and_query.to_string(),
    })
}

/// Valida una URL de asset y reporta el campo del manifiesto en el error.
pub fn validate_asset_url(url: &str, campo: &'static str) -> Result<(), UpdateError> {
    validate_update_url(url)
        .map(|_| ())
        .map_err(|_| UpdateError::InvalidUrl(campo))
}

/// Parsea y valida el manifiesto de actualización.
pub fn parse_manifest(json: &str) -> Result<UpdateManifest, UpdateError> {
    let valor: Value = serde_json::from_str(json).map_err(|e| UpdateError::Json(e.to_string()))?;
    let raiz = valor
        .as_object()
        .ok_or_else(|| UpdateError::Json("la raíz debe ser un objeto JSON".to_string()))?;

    let version = required_string(raiz, "version", "version")?;
    if version.starts_with('v') || version.starts_with('V') {
        return Err(UpdateError::InvalidVersion(version));
    }
    parse_version(&version)?;

    let tag = required_string(raiz, "tag", "tag")?;
    validar_tag(&tag, &version)?;

    let notes_bruto = raiz
        .get("notes")
        .ok_or(UpdateError::MissingField("notes"))?
        .as_str()
        .ok_or_else(|| UpdateError::Json("'notes' debe ser un string".to_string()))?;
    // Si las notas superan `MAX_NOTES_BYTES` se recortan en el mayor borde de
    // carácter UTF-8 que no exceda el límite.
    let notes = if notes_bruto.len() > MAX_NOTES_BYTES {
        truncar_utf8_bytes(notes_bruto, MAX_NOTES_BYTES).to_string()
    } else {
        notes_bruto.to_string()
    };

    let assets_valor = raiz
        .get("assets")
        .ok_or(UpdateError::MissingField("assets"))?;
    let assets = assets_valor
        .as_object()
        .ok_or_else(|| UpdateError::Json("'assets' debe ser un objeto JSON".to_string()))?;

    let exe = parse_asset(
        assets,
        "exe",
        "assets.exe",
        "assets.exe.url",
        "assets.exe.sha256",
    )?;
    let cli = parse_asset(
        assets,
        "cli",
        "assets.cli",
        "assets.cli.url",
        "assets.cli.sha256",
    )?;
    let zip = match assets.get("zip") {
        None => None,
        Some(valor) => {
            let objeto = valor.as_object().ok_or_else(|| {
                UpdateError::Json("'assets.zip' debe ser un objeto JSON".to_string())
            })?;
            Some(parse_asset_obj(
                objeto,
                "assets.zip.url",
                "assets.zip.sha256",
            )?)
        }
    };

    Ok(UpdateManifest {
        version,
        tag,
        notes,
        exe,
        cli,
        zip,
    })
}

fn validar_tag(tag: &str, version: &str) -> Result<(), UpdateError> {
    let invalido = || UpdateError::InvalidVersion(tag.to_string());
    if tag.is_empty() || tag.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalido());
    }
    match tag.strip_prefix('v') {
        Some(resto) if resto == version => Ok(()),
        _ => Err(invalido()),
    }
}

fn truncar_utf8_bytes(texto: &str, max_bytes: usize) -> &str {
    let mut corte = max_bytes.min(texto.len());
    while corte > 0 && !texto.is_char_boundary(corte) {
        corte -= 1;
    }
    &texto[..corte]
}

/// Recorta las notas para mostrarlas en la interfaz.
///
/// Aplica primero el límite de líneas y después el límite de caracteres
/// Unicode, de forma determinista y segura para UTF-8. Devuelve el texto
/// resultante y un booleano que indica si hubo recorte. Si no hay recorte, el
/// texto se devuelve idéntico al original.
pub fn truncate_notes_for_display(notes: &str) -> (String, bool) {
    let mut truncado = false;

    let mut texto = if notes.lines().count() > MAX_NOTES_DISPLAY_LINES {
        truncado = true;
        let mut acumulado = String::new();
        for (indice, linea) in notes.lines().take(MAX_NOTES_DISPLAY_LINES).enumerate() {
            if indice > 0 {
                acumulado.push('\n');
            }
            acumulado.push_str(linea);
        }
        acumulado
    } else {
        notes.to_string()
    };

    if texto.chars().count() > MAX_NOTES_DISPLAY_CHARS {
        truncado = true;
        let byte_fin = texto
            .char_indices()
            .nth(MAX_NOTES_DISPLAY_CHARS)
            .map(|(pos, _)| pos)
            .unwrap_or(texto.len());
        texto.truncate(byte_fin);
    }

    (texto, truncado)
}

fn parse_asset(
    assets: &Map<String, Value>,
    clave: &str,
    ruta_asset: &'static str,
    ruta_url: &'static str,
    ruta_sha: &'static str,
) -> Result<UpdateAsset, UpdateError> {
    let valor = assets
        .get(clave)
        .ok_or(UpdateError::MissingField(ruta_asset))?;
    let objeto = valor
        .as_object()
        .ok_or_else(|| UpdateError::Json(format!("'{ruta_asset}' debe ser un objeto JSON")))?;
    parse_asset_obj(objeto, ruta_url, ruta_sha)
}

fn parse_asset_obj(
    objeto: &Map<String, Value>,
    ruta_url: &'static str,
    ruta_sha: &'static str,
) -> Result<UpdateAsset, UpdateError> {
    let url = required_string(objeto, "url", ruta_url)?;
    validate_asset_url(&url, ruta_url)?;

    let sha_bruto = required_string(objeto, "sha256", ruta_sha)?;
    let sha256 = validar_sha256(&sha_bruto, ruta_sha)?;

    Ok(UpdateAsset { url, sha256 })
}

fn required_string(
    objeto: &Map<String, Value>,
    clave: &str,
    ruta: &'static str,
) -> Result<String, UpdateError> {
    let valor = objeto.get(clave).ok_or(UpdateError::MissingField(ruta))?;
    let texto = valor
        .as_str()
        .ok_or_else(|| UpdateError::Json(format!("'{ruta}' debe ser un string")))?;
    if texto.is_empty() {
        return Err(UpdateError::EmptyField(ruta));
    }
    Ok(texto.to_string())
}

fn validar_sha256(sha: &str, campo: &'static str) -> Result<String, UpdateError> {
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdateError::InvalidSha256(campo));
    }
    Ok(sha.to_ascii_lowercase())
}

/// Compara dos versiones SemVer simplificadas (`v?major.minor.patch[-pre][+build]`).
pub fn compare_versions(a: &str, b: &str) -> Result<Ordering, UpdateError> {
    let va = parse_version(a)?;
    let vb = parse_version(b)?;
    Ok(comparar_parseadas(&va, &vb))
}

/// Indica si `candidate` es estrictamente más nueva que `current`.
pub fn is_newer(candidate: &str, current: &str) -> Result<bool, UpdateError> {
    Ok(compare_versions(candidate, current)? == Ordering::Greater)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Identificador {
    Numerico(u64),
    Alfanumerico(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<Identificador>,
}

fn parse_version(entrada: &str) -> Result<Version, UpdateError> {
    let invalida = || UpdateError::InvalidVersion(entrada.to_string());

    if entrada.is_empty() || entrada.chars().any(|c| c.is_whitespace()) {
        return Err(invalida());
    }

    let sin_v = entrada
        .strip_prefix('v')
        .or_else(|| entrada.strip_prefix('V'))
        .unwrap_or(entrada);

    let (sin_build, build) = match sin_v.split_once('+') {
        Some((cabeza, cola)) => (cabeza, Some(cola)),
        None => (sin_v, None),
    };
    if let Some(build) = build
        && build.split('.').any(|id| !identificador_valido(id))
    {
        return Err(invalida());
    }

    let (nucleo, pre) = match sin_build.find('-') {
        Some(pos) => (&sin_build[..pos], Some(&sin_build[pos + 1..])),
        None => (sin_build, None),
    };

    let partes: Vec<&str> = nucleo.split('.').collect();
    if partes.len() != 3 {
        return Err(invalida());
    }
    let mut numeros = [0u64; 3];
    for (destino, parte) in numeros.iter_mut().zip(partes.iter()) {
        if parte.is_empty() || !parte.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalida());
        }
        *destino = parte.parse::<u64>().map_err(|_| invalida())?;
    }

    let mut pre_parseado = Vec::new();
    if let Some(pre) = pre {
        for id in pre.split('.') {
            pre_parseado.push(parse_identificador_pre(id).ok_or_else(invalida)?);
        }
    }

    Ok(Version {
        major: numeros[0],
        minor: numeros[1],
        patch: numeros[2],
        pre: pre_parseado,
    })
}

fn identificador_valido(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn parse_identificador_pre(id: &str) -> Option<Identificador> {
    if !identificador_valido(id) {
        return None;
    }
    if id.bytes().all(|b| b.is_ascii_digit()) {
        // SemVer: los identificadores numéricos no llevan ceros a la izquierda.
        if id.len() > 1 && id.starts_with('0') {
            return None;
        }
        id.parse::<u64>().ok().map(Identificador::Numerico)
    } else {
        Some(Identificador::Alfanumerico(id.to_string()))
    }
}

fn comparar_parseadas(a: &Version, b: &Version) -> Ordering {
    a.major
        .cmp(&b.major)
        .then_with(|| a.minor.cmp(&b.minor))
        .then_with(|| a.patch.cmp(&b.patch))
        .then_with(|| comparar_pre(&a.pre, &b.pre))
}

fn comparar_pre(a: &[Identificador], b: &[Identificador]) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            for (x, y) in a.iter().zip(b.iter()) {
                let orden = match (x, y) {
                    (Identificador::Numerico(p), Identificador::Numerico(q)) => p.cmp(q),
                    (Identificador::Numerico(_), Identificador::Alfanumerico(_)) => Ordering::Less,
                    (Identificador::Alfanumerico(_), Identificador::Numerico(_)) => {
                        Ordering::Greater
                    }
                    (Identificador::Alfanumerico(p), Identificador::Alfanumerico(q)) => p.cmp(q),
                };
                if orden != Ordering::Equal {
                    return orden;
                }
            }
            a.len().cmp(&b.len())
        }
    }
}

const K_SHA256: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// SHA-256 incremental con estado y buffer en pila, sin asignaciones en heap.
#[derive(Debug, Clone)]
pub struct Sha256 {
    estado: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_bytes: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    /// Inicializa el hash con los vectores iniciales estándar de SHA-256.
    pub fn new() -> Self {
        Self {
            estado: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buffer: [0u8; 64],
            buffer_len: 0,
            total_bytes: 0,
        }
    }

    /// Incorpora datos al hash. Los bloques completos se procesan directamente
    /// desde el slice recibido.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);

        if self.buffer_len > 0 {
            let espacio = 64 - self.buffer_len;
            let tomar = espacio.min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + tomar].copy_from_slice(&data[..tomar]);
            self.buffer_len += tomar;
            data = &data[tomar..];
            if self.buffer_len == 64 {
                let bloque = self.buffer;
                comprimir_bloque(&mut self.estado, &bloque);
                self.buffer_len = 0;
            }
        }

        let (bloques, resto) = data.as_chunks::<64>();
        for bloque in bloques {
            comprimir_bloque(&mut self.estado, bloque);
        }

        if !resto.is_empty() {
            self.buffer[..resto.len()].copy_from_slice(resto);
            self.buffer_len = resto.len();
        }
    }

    /// Aplica el relleno final y devuelve el digest de 32 bytes.
    pub fn finalize(mut self) -> [u8; 32] {
        let longitud_bits = self.total_bytes.wrapping_mul(8);

        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;

        if self.buffer_len > 56 {
            self.buffer[self.buffer_len..].fill(0);
            let bloque = self.buffer;
            comprimir_bloque(&mut self.estado, &bloque);
            self.buffer = [0u8; 64];
        } else {
            self.buffer[self.buffer_len..56].fill(0);
        }
        self.buffer[56..64].copy_from_slice(&longitud_bits.to_be_bytes());
        let bloque = self.buffer;
        comprimir_bloque(&mut self.estado, &bloque);

        let mut salida = [0u8; 32];
        for (indice, palabra) in self.estado.iter().enumerate() {
            salida[indice * 4..indice * 4 + 4].copy_from_slice(&palabra.to_be_bytes());
        }
        salida
    }

    /// Aplica el relleno final y devuelve el digest en hexadecimal minúscula.
    pub fn finalize_hex(self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let digest = self.finalize();
        let mut salida = String::with_capacity(64);
        for byte in digest {
            salida.push(HEX[(byte >> 4) as usize] as char);
            salida.push(HEX[(byte & 0x0f) as usize] as char);
        }
        salida
    }
}

fn comprimir_bloque(estado: &mut [u32; 8], bloque: &[u8; 64]) {
    let mut w = [0u32; 64];
    let mut i = 0;
    while i < 16 {
        let j = i * 4;
        w[i] = u32::from_be_bytes([bloque[j], bloque[j + 1], bloque[j + 2], bloque[j + 3]]);
        i += 1;
    }
    while i < 64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
        i += 1;
    }

    let mut a = estado[0];
    let mut b = estado[1];
    let mut c = estado[2];
    let mut d = estado[3];
    let mut e = estado[4];
    let mut f = estado[5];
    let mut g = estado[6];
    let mut h = estado[7];

    let mut ronda = 0;
    while ronda < 64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K_SHA256[ronda])
            .wrapping_add(w[ronda]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);

        ronda += 1;
    }

    estado[0] = estado[0].wrapping_add(a);
    estado[1] = estado[1].wrapping_add(b);
    estado[2] = estado[2].wrapping_add(c);
    estado[3] = estado[3].wrapping_add(d);
    estado[4] = estado[4].wrapping_add(e);
    estado[5] = estado[5].wrapping_add(f);
    estado[6] = estado[6].wrapping_add(g);
    estado[7] = estado[7].wrapping_add(h);
}

/// Calcula el SHA-256 de `data` y devuelve el digest en hexadecimal minúscula
/// de 64 caracteres. Implementación pura, sin dependencias externas.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize_hex()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cmp::Ordering;

    const SHA_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const SHA_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const SHA_NIST_LONG: &str = "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1";
    const SHA_MILLION_A: &str = "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0";
    const SHA_UPPER: &str = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";

    const URL_EXE: &str =
        "https://github.com/leip1493/spotlite/releases/download/v0.2.0/spotlite.exe";
    const URL_CLI: &str =
        "https://github.com/leip1493/spotlite/releases/download/v0.2.0/spotlite-cli.exe";
    const URL_ZIP: &str =
        "https://github.com/leip1493/spotlite/releases/download/v0.2.0/spotlite.zip";

    fn manifiesto_valido() -> Value {
        json!({
            "version": "1.0.0",
            "tag": "v1.0.0",
            "notes": "",
            "assets": {
                "exe": { "url": URL_EXE, "sha256": SHA_ABC },
                "cli": { "url": URL_CLI, "sha256": SHA_ABC }
            }
        })
    }

    fn manifest_json() -> String {
        format!(
            r#"{{
                "version": "0.2.0",
                "tag": "v0.2.0",
                "notes": "Novedades de la version 0.2.0",
                "assets": {{
                    "exe": {{ "url": "{URL_EXE}", "sha256": "{SHA_ABC}" }},
                    "cli": {{ "url": "{URL_CLI}", "sha256": "{SHA_NIST_LONG}" }},
                    "zip": {{ "url": "{URL_ZIP}", "sha256": "{SHA_EMPTY}" }}
                }}
            }}"#
        )
    }

    #[test]
    fn parse_manifest_completo() {
        let m = parse_manifest(&manifest_json()).expect("manifiesto valido");
        assert_eq!(m.version, "0.2.0");
        assert_eq!(m.tag, "v0.2.0");
        assert_eq!(m.notes, "Novedades de la version 0.2.0");
        assert_eq!(
            m.exe,
            UpdateAsset {
                url: URL_EXE.into(),
                sha256: SHA_ABC.into(),
            }
        );
        assert_eq!(
            m.cli,
            UpdateAsset {
                url: URL_CLI.into(),
                sha256: SHA_NIST_LONG.into(),
            }
        );
        assert_eq!(
            m.zip,
            Some(UpdateAsset {
                url: URL_ZIP.into(),
                sha256: SHA_EMPTY.into(),
            })
        );
    }

    #[test]
    fn parse_manifest_sin_zip() {
        let json = r#"{
            "version": "0.2.0",
            "tag": "v0.2.0",
            "notes": "notas",
            "assets": {
                "exe": { "url": "https://github.com/leip1493/spotlite/releases/download/v0.2.0/spotlite.exe", "sha256": "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855" },
                "cli": { "url": "https://objects.githubusercontent.com/spotlite-cli.exe", "sha256": "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD" }
            }
        }"#;
        let m = parse_manifest(json).expect("manifiesto sin zip");
        assert!(m.zip.is_none());
        assert_eq!(m.exe.sha256, SHA_EMPTY);
        assert_eq!(m.cli.sha256, SHA_ABC);
        assert_eq!(
            m.cli.url,
            "https://objects.githubusercontent.com/spotlite-cli.exe"
        );
    }

    #[test]
    fn parse_manifest_normaliza_sha_a_minusculas() {
        let mut valor = manifiesto_valido();
        valor["version"] = json!("0.2.0");
        valor["tag"] = json!("v0.2.0");
        valor["assets"]["exe"]["sha256"] = json!(SHA_UPPER);
        valor["assets"]["cli"]["sha256"] = json!(SHA_UPPER);
        let m = parse_manifest(&valor.to_string()).expect("sha en mayusculas");
        assert_eq!(m.exe.sha256, SHA_ABC);
        assert_eq!(m.cli.sha256, SHA_ABC);
        assert_eq!(m.notes, "");
    }

    #[test]
    fn parse_manifest_notes_multilinea() {
        let mut valor = manifiesto_valido();
        valor["version"] = json!("0.2.0");
        valor["tag"] = json!("v0.2.0");
        valor["notes"] = json!("linea 1\nlinea 2\r\nlinea 3");
        let m = parse_manifest(&valor.to_string()).expect("notas multilinea");
        assert_eq!(m.notes, "linea 1\nlinea 2\r\nlinea 3");
    }

    #[test]
    fn parse_manifest_json_invalido() {
        assert!(matches!(parse_manifest("{"), Err(UpdateError::Json(_))));
        assert!(matches!(parse_manifest("[]"), Err(UpdateError::Json(_))));
    }

    #[test]
    fn parse_manifest_campos_faltantes() {
        let mut caso = manifiesto_valido();
        caso.as_object_mut().unwrap().remove("version");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("version"))
        );

        let mut caso = manifiesto_valido();
        caso.as_object_mut().unwrap().remove("tag");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("tag"))
        );

        let mut caso = manifiesto_valido();
        caso.as_object_mut().unwrap().remove("notes");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("notes"))
        );

        let mut caso = manifiesto_valido();
        caso.as_object_mut().unwrap().remove("assets");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("assets"))
        );

        let mut caso = manifiesto_valido();
        caso["assets"].as_object_mut().unwrap().remove("exe");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("assets.exe"))
        );

        let mut caso = manifiesto_valido();
        caso["assets"].as_object_mut().unwrap().remove("cli");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("assets.cli"))
        );

        let mut caso = manifiesto_valido();
        caso["assets"]["exe"].as_object_mut().unwrap().remove("url");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("assets.exe.url"))
        );

        let mut caso = manifiesto_valido();
        caso["assets"]["exe"]
            .as_object_mut()
            .unwrap()
            .remove("sha256");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("assets.exe.sha256"))
        );

        let mut caso = manifiesto_valido();
        caso["assets"]["cli"].as_object_mut().unwrap().remove("url");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("assets.cli.url"))
        );

        let mut caso = manifiesto_valido();
        caso["assets"]["cli"]
            .as_object_mut()
            .unwrap()
            .remove("sha256");
        assert_eq!(
            parse_manifest(&caso.to_string()),
            Err(UpdateError::MissingField("assets.cli.sha256"))
        );
    }

    #[test]
    fn parse_manifest_rechaza_campos_vacios() {
        let caso = |json: &str| parse_manifest(json).unwrap_err();

        let mut valor = manifiesto_valido();
        valor["version"] = json!("");
        assert_eq!(caso(&valor.to_string()), UpdateError::EmptyField("version"));

        let mut valor = manifiesto_valido();
        valor["tag"] = json!("");
        assert_eq!(caso(&valor.to_string()), UpdateError::EmptyField("tag"));

        let mut valor = manifiesto_valido();
        valor["assets"]["exe"]["url"] = json!("");
        assert_eq!(
            caso(&valor.to_string()),
            UpdateError::EmptyField("assets.exe.url")
        );

        let mut valor = manifiesto_valido();
        valor["assets"]["exe"]["sha256"] = json!("");
        assert_eq!(
            caso(&valor.to_string()),
            UpdateError::EmptyField("assets.exe.sha256")
        );

        let mut valor = manifiesto_valido();
        valor["assets"]["zip"] = json!({ "url": URL_ZIP, "sha256": "" });
        assert_eq!(
            caso(&valor.to_string()),
            UpdateError::EmptyField("assets.zip.sha256")
        );
    }

    #[test]
    fn parse_manifest_sha_invalido() {
        let con_sha = |sha: &str| {
            let mut valor = manifiesto_valido();
            valor["assets"]["exe"]["sha256"] = json!(sha);
            valor.to_string()
        };
        assert_eq!(
            parse_manifest(&con_sha("abc")),
            Err(UpdateError::InvalidSha256("assets.exe.sha256"))
        );
        assert_eq!(
            parse_manifest(&con_sha(&"g".repeat(64))),
            Err(UpdateError::InvalidSha256("assets.exe.sha256"))
        );
        assert_eq!(
            parse_manifest(&con_sha(&"a".repeat(63))),
            Err(UpdateError::InvalidSha256("assets.exe.sha256"))
        );
        assert_eq!(
            parse_manifest(&con_sha(&"a".repeat(65))),
            Err(UpdateError::InvalidSha256("assets.exe.sha256"))
        );
        let mut valor = manifiesto_valido();
        valor["assets"]["zip"] = json!({ "url": URL_ZIP, "sha256": "zz" });
        assert_eq!(
            parse_manifest(&valor.to_string()),
            Err(UpdateError::InvalidSha256("assets.zip.sha256"))
        );
    }

    #[test]
    fn parse_manifest_url_invalida() {
        let con_url = |url: &str| {
            let mut valor = manifiesto_valido();
            valor["assets"]["exe"]["url"] = json!(url);
            valor.to_string()
        };
        let hostiles = [
            "http://github.com/a.exe",
            "ftp://github.com/a.exe",
            "https://",
            "https://example.com/a.exe",
            "https://github.com/con espacio",
            "https://github.com.evil.tld/a.exe",
            "https://user@github.com/a.exe",
            "https://github.com:443/a.exe",
            "https://127.0.0.1/a.exe",
            "https://localhost/a.exe",
        ];
        for url in hostiles {
            assert_eq!(
                parse_manifest(&con_url(url)),
                Err(UpdateError::InvalidUrl("assets.exe.url")),
                "url hostil {url}"
            );
        }

        let mut valor = manifiesto_valido();
        valor["assets"]["cli"]["url"] = json!("http://github.com/b.exe");
        assert_eq!(
            parse_manifest(&valor.to_string()),
            Err(UpdateError::InvalidUrl("assets.cli.url"))
        );

        let mut valor = manifiesto_valido();
        valor["assets"]["exe"]["url"] = json!("https://release-assets.githubusercontent.com/a.exe");
        valor["assets"]["cli"]["url"] = json!("https://OBJECTS.GITHUBUSERCONTENT.COM/b.exe");
        assert!(parse_manifest(&valor.to_string()).is_ok());
    }

    #[test]
    fn parse_manifest_version_invalida() {
        for version in [
            "1", "1.2", "abc", "1.2.x", "1.2.3.4", "1.2.3-", "v", "1..0", "v1.0.0",
        ] {
            let mut valor = manifiesto_valido();
            valor["version"] = json!(version);
            assert_eq!(
                parse_manifest(&valor.to_string()),
                Err(UpdateError::InvalidVersion(version.to_string())),
                "version invalida {version}"
            );
        }
    }

    #[test]
    fn parse_manifest_tag_estricto() {
        // Casos válidos: tag = "v" + version.
        for (version, tag) in [("1.2.3", "v1.2.3"), ("1.2.3-rc.1", "v1.2.3-rc.1")] {
            let mut valor = manifiesto_valido();
            valor["version"] = json!(version);
            valor["tag"] = json!(tag);
            assert!(parse_manifest(&valor.to_string()).is_ok());
        }

        // Casos inválidos: prefijos de más, sin `v`, mayúscula o desajuste.
        let invalidos = [
            ("0.1.0", "vv0.1.0"),
            ("0.1.0", "V0.1.0"),
            ("0.1.0", "0.1.0"),
            ("0.1.0", "v0.2.0"),
            ("0.1.0", "v1"),
            ("0.1.0", "v0.1.0 "),
            ("0.1.0", "v0.1.0\n"),
            ("0.1.0", "v0.1.0\u{0000}"),
        ];
        for (version, tag) in invalidos {
            let mut valor = manifiesto_valido();
            valor["version"] = json!(version);
            valor["tag"] = json!(tag);
            assert_eq!(
                parse_manifest(&valor.to_string()),
                Err(UpdateError::InvalidVersion(tag.to_string())),
                "tag invalido {tag:?}"
            );
        }

        // El version del manifiesto no debe llevar prefijo `v`.
        let mut valor = manifiesto_valido();
        valor["version"] = json!("v1.0.0");
        valor["tag"] = json!("vv1.0.0");
        assert_eq!(
            parse_manifest(&valor.to_string()),
            Err(UpdateError::InvalidVersion("v1.0.0".to_string()))
        );
    }

    #[test]
    fn parse_manifest_tipos_incorrectos() {
        let mut valor = manifiesto_valido();
        valor["version"] = json!(1);
        assert!(matches!(
            parse_manifest(&valor.to_string()),
            Err(UpdateError::Json(_))
        ));

        let mut valor = manifiesto_valido();
        valor["tag"] = json!(1);
        assert!(matches!(
            parse_manifest(&valor.to_string()),
            Err(UpdateError::Json(_))
        ));

        let mut valor = manifiesto_valido();
        valor["notes"] = json!(null);
        assert!(matches!(
            parse_manifest(&valor.to_string()),
            Err(UpdateError::Json(_))
        ));

        let mut valor = manifiesto_valido();
        valor["assets"]["zip"] = json!(null);
        assert!(matches!(
            parse_manifest(&valor.to_string()),
            Err(UpdateError::Json(_))
        ));
    }

    #[test]
    fn parse_manifest_notas_limite_bytes_utf8() {
        let con_notas = |notes: &str| {
            let mut valor = manifiesto_valido();
            valor["version"] = json!("0.2.0");
            valor["tag"] = json!("v0.2.0");
            valor["notes"] = json!(notes);
            valor.to_string()
        };

        // Límite exacto con `ñ` (2 bytes por carácter): no se recorta.
        let exacto = "ñ".repeat(MAX_NOTES_BYTES / 2);
        assert_eq!(exacto.len(), MAX_NOTES_BYTES);
        let m = parse_manifest(&con_notas(&exacto)).expect("notas en limite exacto");
        assert_eq!(m.notes, exacto);

        // Un carácter más supera el límite y se recorta en borde UTF-8.
        let pasado = format!("{exacto}ñ");
        assert_eq!(pasado.len(), MAX_NOTES_BYTES + 2);
        let m = parse_manifest(&con_notas(&pasado)).expect("notas multibyte pasadas");
        assert_eq!(m.notes.len(), MAX_NOTES_BYTES);
        assert_eq!(m.notes, exacto);
        assert!(m.notes.is_char_boundary(m.notes.len()));

        // `—` (3 bytes): el corte no puede caer a la mitad de un carácter.
        let guiones = "—".repeat(MAX_NOTES_BYTES / 3 + 1);
        assert!(guiones.len() > MAX_NOTES_BYTES);
        let m = parse_manifest(&con_notas(&guiones)).expect("notas con em dash");
        assert!(m.notes.len() <= MAX_NOTES_BYTES);
        assert_eq!(m.notes.len(), MAX_NOTES_BYTES - 1);
        assert_eq!(m.notes.chars().count(), MAX_NOTES_BYTES / 3);
        assert!(m.notes.chars().all(|c| c == '—'));

        // Emoji (4 bytes): límite exacto divisible por 4.
        let emojis = "😀".repeat(MAX_NOTES_BYTES / 4 + 1);
        assert!(emojis.len() > MAX_NOTES_BYTES);
        let m = parse_manifest(&con_notas(&emojis)).expect("notas con emojis");
        assert_eq!(m.notes.len(), MAX_NOTES_BYTES);
        assert_eq!(m.notes.chars().count(), MAX_NOTES_BYTES / 4);

        let exacto_emojis = "😀".repeat(MAX_NOTES_BYTES / 4);
        let m = parse_manifest(&con_notas(&exacto_emojis)).expect("emojis en limite exacto");
        assert_eq!(m.notes, exacto_emojis);

        // Mezcla cuyo corte cae antes de un carácter de 2 bytes.
        let mezcla = format!("{}ñ", "a".repeat(MAX_NOTES_BYTES - 1));
        assert_eq!(mezcla.len(), MAX_NOTES_BYTES + 1);
        let m = parse_manifest(&con_notas(&mezcla)).expect("mezcla en limite");
        assert_eq!(m.notes.len(), MAX_NOTES_BYTES - 1);
        assert_eq!(m.notes, "a".repeat(MAX_NOTES_BYTES - 1));
    }

    #[test]
    fn validate_update_url_acepta_hosts_permitidos() {
        let con_ruta = validate_update_url(URL_EXE).expect("URL permitida");
        assert_eq!(con_ruta.host, "github.com");
        assert_eq!(
            con_ruta.path_and_query,
            "/leip1493/spotlite/releases/download/v0.2.0/spotlite.exe"
        );

        let mayus = validate_update_url("https://GitHub.COM/ruta?x=1").expect("mayusculas");
        assert_eq!(mayus.host, "github.com");
        assert_eq!(mayus.path_and_query, "/ruta?x=1");

        let sin_ruta = validate_update_url("https://github.com").expect("sin ruta");
        assert_eq!(sin_ruta.host, "github.com");
        assert_eq!(sin_ruta.path_and_query, "/");

        for host in ALLOWED_UPDATE_HOSTS {
            assert!(is_allowed_update_host(host));
            assert!(is_allowed_update_host(&host.to_ascii_uppercase()));
            let url = format!("https://{host}/archivo");
            let parsed = validate_update_url(&url).expect("host permitido");
            assert_eq!(parsed.host, *host);
            assert_eq!(parsed.path_and_query, "/archivo");
        }

        assert_eq!(validate_asset_url(URL_EXE, "assets.exe.url"), Ok(()));
        assert_eq!(
            validate_asset_url(
                "https://release-assets.githubusercontent.com/a",
                "assets.zip.url"
            ),
            Ok(())
        );
    }

    #[test]
    fn is_allowed_update_host_exacto_sin_sufijos() {
        for host in [
            "example.com",
            "github.com.evil.tld",
            "evil-github.com",
            "sub.github.com",
            "github.com.",
            "localhost",
            "127.0.0.1",
            "github.com ",
            "",
        ] {
            assert!(!is_allowed_update_host(host), "no debe permitir {host:?}");
        }
    }

    #[test]
    fn validate_update_url_rechaza_hostiles() {
        let hostiles = [
            "",
            "http://github.com/a.exe",
            "ftp://github.com/a.exe",
            "HTTPS://github.com/a.exe",
            "https://",
            "https:///ruta",
            "https://localhost/x",
            "https://127.0.0.1/x",
            "https://[::1]/x",
            "https://10.0.0.1/x",
            "https://192.168.1.1/x",
            "https://172.16.0.1/x",
            "https://github.com.evil.tld/x",
            "https://evil-github.com/x",
            "https://sub.github.com/x",
            "https://github.com./x",
            "https://github.com%2e.evil.tld/x",
            "https://user@github.com/x",
            "https://user:pass@github.com/x",
            "https://github.com@evil.com/x",
            "https://@github.com/x",
            "https://github.com:443/x",
            "https://github.com:8443/x",
            "https://github.com\\evil.com/x",
            "https://github.com/x\\y",
            "https://github.com/con espacio",
            "https://github.com/ con",
            " https://github.com/x",
            "https://github.com/x ",
            "https://github.com/x\n",
            "https://github.com/x\t",
            "https://github.com/x\u{0000}",
            "https://github.com/x\u{007f}",
            "https://github.com/x\u{0085}",
            "https://github.com?x=1",
            "https://github.com#frag",
            "https://ñ.com/x",
        ];
        for url in hostiles {
            assert!(
                matches!(validate_update_url(url), Err(UpdateError::InvalidUrl(_))),
                "debio rechazar {url:?}"
            );
        }
    }

    #[test]
    fn validate_asset_url_mapea_errores_al_campo() {
        assert_eq!(validate_asset_url(URL_EXE, "assets.exe.url"), Ok(()));
        assert_eq!(
            validate_asset_url("http://github.com/a", "assets.exe.url"),
            Err(UpdateError::InvalidUrl("assets.exe.url"))
        );
        assert_eq!(
            validate_asset_url("https://example.com/a", "assets.cli.url"),
            Err(UpdateError::InvalidUrl("assets.cli.url"))
        );
    }

    #[test]
    fn truncate_notes_for_display_sin_truncar() {
        let corta = "linea 1\nlinea 2";
        assert_eq!(
            truncate_notes_for_display(corta),
            (corta.to_string(), false)
        );
        assert_eq!(truncate_notes_for_display(""), (String::new(), false));

        let limite_lineas = (0..MAX_NOTES_DISPLAY_LINES)
            .map(|i| format!("l{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (texto, truncado) = truncate_notes_for_display(&limite_lineas);
        assert!(!truncado);
        assert_eq!(texto, limite_lineas);

        let limite_chars = "ñ".repeat(MAX_NOTES_DISPLAY_CHARS);
        let (texto, truncado) = truncate_notes_for_display(&limite_chars);
        assert!(!truncado);
        assert_eq!(texto, limite_chars);
    }

    #[test]
    fn truncate_notes_for_display_por_lineas() {
        let muchas = (0..MAX_NOTES_DISPLAY_LINES + 1)
            .map(|i| format!("linea {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (texto, truncado) = truncate_notes_for_display(&muchas);
        assert!(truncado);
        assert_eq!(texto.lines().count(), MAX_NOTES_DISPLAY_LINES);
        let esperado = muchas
            .lines()
            .take(MAX_NOTES_DISPLAY_LINES)
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(texto, esperado);
        assert!(!texto.ends_with('\n'));
    }

    #[test]
    fn truncate_notes_for_display_por_chars() {
        let larga = "😀".repeat(MAX_NOTES_DISPLAY_CHARS + 10);
        let (texto, truncado) = truncate_notes_for_display(&larga);
        assert!(truncado);
        assert_eq!(texto.chars().count(), MAX_NOTES_DISPLAY_CHARS);
        assert_eq!(texto, "😀".repeat(MAX_NOTES_DISPLAY_CHARS));

        let mezcla = format!(
            "{}ñ{}",
            "a".repeat(MAX_NOTES_DISPLAY_CHARS - 1),
            "—".repeat(10)
        );
        let (texto, truncado) = truncate_notes_for_display(&mezcla);
        assert!(truncado);
        assert_eq!(texto.chars().count(), MAX_NOTES_DISPLAY_CHARS);
        assert!(texto.ends_with('ñ'));
        assert!(texto.is_char_boundary(texto.len()));
    }

    #[test]
    fn truncate_notes_for_display_lineas_y_chars() {
        let lineas = (0..MAX_NOTES_DISPLAY_LINES + 5)
            .map(|i| format!("{i:04}{}", "x".repeat(100)))
            .collect::<Vec<_>>()
            .join("\n");
        let (texto, truncado) = truncate_notes_for_display(&lineas);
        assert!(truncado);
        assert!(texto.lines().count() <= MAX_NOTES_DISPLAY_LINES);
        assert_eq!(texto.chars().count(), MAX_NOTES_DISPLAY_CHARS);
    }

    #[test]
    fn default_manifest_url() {
        assert_eq!(
            DEFAULT_MANIFEST_URL,
            "https://github.com/leip1493/spotlite/releases/latest/download/latest.json"
        );
        assert!(validate_update_url(DEFAULT_MANIFEST_URL).is_ok());
    }

    #[test]
    fn compare_versions_basico() {
        assert_eq!(compare_versions("0.1.0", "0.2.0").unwrap(), Ordering::Less);
        assert_eq!(
            compare_versions("0.10.0", "0.9.0").unwrap(),
            Ordering::Greater
        );
        assert_eq!(compare_versions("1.2.3", "1.2.3").unwrap(), Ordering::Equal);
        assert_eq!(compare_versions("1.2.3", "1.2.4").unwrap(), Ordering::Less);
        assert_eq!(
            compare_versions("2.0.0", "1.99.99").unwrap(),
            Ordering::Greater
        );
    }

    #[test]
    fn compare_versions_prefijo_v() {
        assert_eq!(
            compare_versions("v1.2.3", "1.2.3").unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare_versions("V1.2.3", "v1.2.3").unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare_versions("v0.2.0", "0.1.0").unwrap(),
            Ordering::Greater
        );
    }

    #[test]
    fn compare_versions_prerelease_menor_que_release() {
        assert_eq!(
            compare_versions("1.0.0-alpha", "1.0.0").unwrap(),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("1.0.0", "1.0.0-rc.1").unwrap(),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("1.0.0-rc.1", "1.0.0-rc.1").unwrap(),
            Ordering::Equal
        );
    }

    #[test]
    fn compare_versions_orden_prerelease_semver() {
        let ordenados = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
        ];
        for par in ordenados.windows(2) {
            assert_eq!(
                compare_versions(par[0], par[1]).unwrap(),
                Ordering::Less,
                "{} < {}",
                par[0],
                par[1]
            );
            assert_eq!(
                compare_versions(par[1], par[0]).unwrap(),
                Ordering::Greater,
                "{} > {}",
                par[1],
                par[0]
            );
        }
    }

    #[test]
    fn compare_versions_prerelease_numerico() {
        assert_eq!(
            compare_versions("1.0.0-2", "1.0.0-10").unwrap(),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("1.0.0-1", "1.0.0-alpha").unwrap(),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("1.0.0-alpha", "1.0.0-1").unwrap(),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("1.0.0-alpha.1", "1.0.0-alpha.beta").unwrap(),
            Ordering::Less
        );
    }

    #[test]
    fn compare_versions_ignora_build() {
        assert_eq!(
            compare_versions("1.0.0+build.1", "1.0.0").unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare_versions("1.0.0+001", "1.0.0+999").unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare_versions("1.0.0-rc.1+001", "1.0.0-rc.1").unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            compare_versions("1.0.0-rc.1+001", "1.0.0").unwrap(),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("2.0.0+a", "1.0.0+z").unwrap(),
            Ordering::Greater
        );
    }

    #[test]
    fn compare_versions_invalidas() {
        let invalidas = [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "1..0",
            ".1.2",
            "1.2.",
            "1.2.3-",
            "a.b.c",
            "v",
            "v1.2",
            "1.2.-3",
            "1.2.3+",
            "1.2.3-alpha..1",
            "1.2.3-01",
            "1.2.3-a_b",
        ];
        for v in invalidas {
            assert_eq!(
                compare_versions(v, "1.0.0"),
                Err(UpdateError::InvalidVersion(v.to_string())),
                "version invalida {v}"
            );
            assert_eq!(
                compare_versions("1.0.0", v),
                Err(UpdateError::InvalidVersion(v.to_string())),
                "version invalida {v}"
            );
        }
    }

    #[test]
    fn is_newer_casos() {
        assert!(is_newer("0.2.0", "0.1.0").unwrap());
        assert!(!is_newer("0.1.0", "0.2.0").unwrap());
        assert!(!is_newer("0.1.0", "0.1.0").unwrap());
        assert!(is_newer("v1.0.0", "1.0.0-rc.1").unwrap());
        assert!(!is_newer("1.0.0-rc.1", "1.0.0").unwrap());
        assert!(is_newer("0.10.0", "0.9.0").unwrap());
        assert_eq!(
            is_newer("nope", "1.0.0"),
            Err(UpdateError::InvalidVersion("nope".to_string()))
        );
    }

    #[test]
    fn sha256_vectores_nist() {
        assert_eq!(sha256_hex(b""), SHA_EMPTY);
        assert_eq!(sha256_hex(b"abc"), SHA_ABC);
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            SHA_NIST_LONG
        );
        assert_eq!(sha256_hex("a".repeat(1_000_000).as_bytes()), SHA_MILLION_A);
    }

    #[test]
    fn sha256_incremental_vectores_nist() {
        let h = Sha256::new();
        assert_eq!(h.finalize_hex(), SHA_EMPTY);

        let mut h = Sha256::default();
        h.update(b"abc");
        assert_eq!(h.finalize_hex(), SHA_ABC);

        let largo = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        let mut h = Sha256::new();
        h.update(&largo[..10]);
        h.update(&largo[10..]);
        assert_eq!(h.finalize_hex(), SHA_NIST_LONG);

        let millon = "a".repeat(1_000_000);
        let mut h = Sha256::new();
        for trozo in millon.as_bytes().chunks(999) {
            h.update(trozo);
        }
        assert_eq!(h.finalize_hex(), SHA_MILLION_A);

        let mut h = Sha256::new();
        h.update(b"");
        h.update(b"abc");
        h.update(b"");
        let digest = h.finalize();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, SHA_ABC);
    }

    #[test]
    fn sha256_streaming_chunks_varios_tamanos() {
        let datos: Vec<u8> = (0..2000u32).map(|i| (i % 251) as u8).collect();
        let esperado = sha256_hex(&datos);
        for tamano in [1usize, 7, 55, 56, 63, 64, 65, 127, 128, 1000] {
            let mut h = Sha256::new();
            for trozo in datos.chunks(tamano) {
                h.update(trozo);
            }
            assert_eq!(h.finalize_hex(), esperado, "tamano de chunk {tamano}");
        }
    }

    #[test]
    fn sha256_streaming_byte_a_byte_limites_de_padding() {
        for len in [0usize, 1, 55, 56, 57, 63, 64, 65, 119, 120, 127, 128, 129] {
            let datos: Vec<u8> = (0..len).map(|i| (i % 256) as u8).collect();
            let esperado = sha256_hex(&datos);
            let mut h = Sha256::new();
            for byte in &datos {
                h.update(std::slice::from_ref(byte));
            }
            assert_eq!(h.finalize_hex(), esperado, "len {len} byte a byte");

            let mut h = Sha256::new();
            h.update(&datos);
            assert_eq!(h.finalize_hex(), esperado, "len {len} de una vez");
        }
    }

    #[test]
    fn sha256_longitud_y_hex() {
        let h = sha256_hex(b"hola mundo");
        assert_eq!(h.len(), 64);
        assert!(
            h.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
    }

    #[test]
    fn error_display_no_vacio() {
        let errores = [
            UpdateError::Json("detalle".into()),
            UpdateError::MissingField("version"),
            UpdateError::EmptyField("tag"),
            UpdateError::InvalidUrl("assets.exe.url"),
            UpdateError::InvalidSha256("assets.cli.sha256"),
            UpdateError::InvalidVersion("1.2".into()),
        ];
        for e in errores {
            assert!(!e.to_string().is_empty());
        }
    }
}
