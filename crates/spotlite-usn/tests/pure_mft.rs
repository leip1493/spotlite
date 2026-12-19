mod common;

use common::{
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY, TS_2024_01_01, UNIX_2024_01_01, put_u16_at,
    usn_record_v2, usn_record_v3,
};
use spotlite_usn::{MftRecord, UsnError, parse_mft_enum_buffer};

#[test]
fn parse_mft_enum_buffer_reads_next_start_id_and_maps_v2_records() {
    let r1 = usn_record_v2(
        10,
        5,
        150,
        TS_2024_01_01,
        0x100,
        FILE_ATTRIBUTE_DIRECTORY,
        "Users",
    );
    let r2 = usn_record_v2(
        11,
        10,
        200,
        TS_2024_01_01 + 10_000_000,
        0x100,
        FILE_ATTRIBUTE_ARCHIVE,
        "nota.txt",
    );
    let mut buf = Vec::new();
    buf.extend_from_slice(&0xABCDu64.to_le_bytes());
    buf.extend_from_slice(&r1);
    buf.extend_from_slice(&r2);

    let (records, next_start_id, next_usn) =
        parse_mft_enum_buffer(&buf).expect("buffer ENUM_USN_DATA válido");
    assert_eq!(next_start_id, 0xABCD);
    assert_eq!(next_usn, 200);
    assert_eq!(
        records,
        vec![
            MftRecord {
                file_id: 10,
                parent_id: 5,
                name: "Users".to_string(),
                is_dir: true,
                size: 0,
                mtime: UNIX_2024_01_01,
            },
            MftRecord {
                file_id: 11,
                parent_id: 10,
                name: "nota.txt".to_string(),
                is_dir: false,
                size: 0,
                mtime: UNIX_2024_01_01 + 1,
            },
        ]
    );
}

#[test]
fn parse_mft_enum_buffer_accepts_prefix_only_and_empty_buffers() {
    let mut prefix = Vec::new();
    prefix.extend_from_slice(&77u64.to_le_bytes());
    assert_eq!(
        parse_mft_enum_buffer(&prefix).expect("sólo prefijo es válido"),
        (Vec::new(), 77, 0)
    );
    assert_eq!(
        parse_mft_enum_buffer(&[]).expect("buffer vacío"),
        (Vec::new(), 0, 0)
    );
}

#[test]
fn parse_mft_enum_buffer_supports_v3_records() {
    let r = usn_record_v3(
        (7u128 << 64) | 42,
        (3u128 << 64) | 5,
        300,
        TS_2024_01_01,
        0x100,
        FILE_ATTRIBUTE_ARCHIVE,
        "v3-dir.txt",
    );
    let mut buf = Vec::new();
    buf.extend_from_slice(&99u64.to_le_bytes());
    buf.extend_from_slice(&r);
    let (records, next_start_id, next_usn) =
        parse_mft_enum_buffer(&buf).expect("V3 en ENUM_USN_DATA");
    assert_eq!(next_start_id, 99);
    assert_eq!(next_usn, 300);
    assert_eq!(
        records,
        vec![MftRecord {
            file_id: 42,
            parent_id: 5,
            name: "v3-dir.txt".to_string(),
            is_dir: false,
            size: 0,
            mtime: UNIX_2024_01_01,
        }]
    );
}

#[test]
fn parse_mft_enum_buffer_maps_pre_1970_timestamp_to_zero() {
    let r = usn_record_v2(
        1,
        5,
        10,
        0, // FILETIME 0 = 1601
        0,
        FILE_ATTRIBUTE_ARCHIVE,
        "old",
    );
    let mut buf = Vec::new();
    buf.extend_from_slice(&1u64.to_le_bytes());
    buf.extend_from_slice(&r);
    let (records, _, _) = parse_mft_enum_buffer(&buf).expect("timestamp viejo");
    assert_eq!(records[0].mtime, 0);
}

#[test]
fn parse_mft_enum_buffer_rejects_short_prefix() {
    for len in 1..8usize {
        let buf = vec![0xABu8; len];
        match parse_mft_enum_buffer(&buf) {
            Err(UsnError::Corrupt(detail)) => assert!(!detail.is_empty()),
            other => panic!("len {len}: se esperaba Corrupt, llegó {other:?}"),
        }
    }
}

#[test]
fn parse_mft_enum_buffer_propagates_record_corruption_after_prefix() {
    let mut good = usn_record_v2(1, 5, 10, TS_2024_01_01, 0, FILE_ATTRIBUTE_ARCHIVE, "ok");
    good.extend_from_slice(&[0xFFu8; 12]); // basura que no es un registro válido
    let mut buf = Vec::new();
    buf.extend_from_slice(&123u64.to_le_bytes());
    buf.extend_from_slice(&good);
    assert!(matches!(
        parse_mft_enum_buffer(&buf),
        Err(UsnError::Corrupt(_))
    ));

    let mut unknown = usn_record_v2(1, 5, 10, TS_2024_01_01, 0, FILE_ATTRIBUTE_ARCHIVE, "v");
    put_u16_at(&mut unknown, 4, 9);
    let mut buf2 = Vec::new();
    buf2.extend_from_slice(&123u64.to_le_bytes());
    buf2.extend_from_slice(&unknown);
    assert!(matches!(
        parse_mft_enum_buffer(&buf2),
        Err(UsnError::Corrupt(_))
    ));
}
