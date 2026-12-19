//! Cambios incrementales que el índice debe aplicar (vengan del walker, del
//! watcher o del journal USN).

use crate::entry::Entry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delta {
    /// Alta o actualización por `file_id` (si `file_id == 0` se usa el `path`).
    Upsert(Entry),
    /// Baja de la entrada identificada por `file_id`.
    Remove { file_id: u64 },
    /// Renombre/movimiento: misma entrada (`file_id`), nueva ruta completa.
    Rename { file_id: u64, new_path: String },
}
