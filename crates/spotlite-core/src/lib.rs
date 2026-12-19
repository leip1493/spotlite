//! Núcleo puro de Spotlite: sin Win32, testeable en cualquier OS.
//!
//! Contrato congelado para el resto de los crates:
//! - [`query`]: parser de la query (`parse`, `Query`)
//! - [`score`]: ranking de un nombre contra una query (`score`, `literal_tier`)
//! - [`entry`]: `Entry` normalizado (path, name, is_dir, size, mtime, file_id)
//! - [`delta`]: cambios incrementales (`Delta`)

pub mod delta;
pub mod entry;
pub mod nlu;
pub mod query;
pub mod score;
