mod common;

use common::{
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY, TS_2024_01_01, put_u16_at, put_u32_at,
    usn_record_v2, usn_record_v3,
};
use spotlite_usn::{UsnChange, UsnError, parse_usn_records};

fn valid_v2() -> Vec<u8> {
    usn_record_v2(
        0x1234,
        5,
        77,
        TS_2024_01_01,
        0x100,
        FILE_ATTRIBUTE_ARCHIVE,
        "hola.txt",
    )
}

fn assert_corrupt(res: Result<Vec<UsnChange>, UsnError>) {
    match res {
        Err(UsnError::Corrupt(detail)) => {
            assert!(!detail.is_empty(), "Corrupt debe traer detalle");
        }
        other => panic!("se esperaba Corrupt, llegó {other:?}"),
    }
}

#[test]
fn parse_usn_records_parses_single_v2_record() {
    let rec = valid_v2();
    let parsed = parse_usn_records(&rec).expect("registro V2 válido");
    assert_eq!(
        parsed,
        vec![UsnChange {
            file_id: 0x1234,
            parent_id: 5,
            name: "hola.txt".to_string(),
            is_dir: false,
            reason: 0x100,
            usn: 77,
        }]
    );
}

#[test]
fn parse_usn_records_accepts_empty_buffer() {
    assert_eq!(
        parse_usn_records(&[]).expect("buffer vacío válido"),
        Vec::new()
    );
}

#[test]
fn parse_usn_records_parses_multiple_v2_records_with_padding_and_unicode() {
    let r1 = usn_record_v2(
        100,
        5,
        10,
        TS_2024_01_01,
        0x100,
        FILE_ATTRIBUTE_ARCHIVE,
        "ñandú-😀.txt",
    );
    let r2 = usn_record_v2(
        101,
        100,
        12,
        TS_2024_01_01 + 10_000_000,
        0x2,
        FILE_ATTRIBUTE_DIRECTORY,
        "Carpeta",
    );
    assert_eq!(r1.len() % 8, 0);
    assert_eq!(r2.len() % 8, 0);
    assert!(r1.len() > 60 + "ñandú-😀.txt".encode_utf16().count() * 2);

    let mut buf = r1.clone();
    buf.extend_from_slice(&r2);
    let parsed = parse_usn_records(&buf).expect("dos registros V2 válidos");
    assert_eq!(parsed.len(), 2);
    assert_eq!(
        parsed[0],
        UsnChange {
            file_id: 100,
            parent_id: 5,
            name: "ñandú-😀.txt".to_string(),
            is_dir: false,
            reason: 0x100,
            usn: 10,
        }
    );
    assert_eq!(
        parsed[1],
        UsnChange {
            file_id: 101,
            parent_id: 100,
            name: "Carpeta".to_string(),
            is_dir: true,
            reason: 0x2,
            usn: 12,
        }
    );
}

#[test]
fn parse_usn_records_parses_v3_record_taking_low_64_bits_of_file_id() {
    let rec = usn_record_v3(
        (0xAAAA_BBBBu128 << 64) | 0x1234,
        (0xCCCC_DDDDu128 << 64) | 5,
        900,
        TS_2024_01_01,
        0x200,
        FILE_ATTRIBUTE_ARCHIVE,
        "v3.txt",
    );
    let parsed = parse_usn_records(&rec).expect("registro V3 válido");
    assert_eq!(
        parsed,
        vec![UsnChange {
            file_id: 0x1234,
            parent_id: 5,
            name: "v3.txt".to_string(),
            is_dir: false,
            reason: 0x200,
            usn: 900,
        }]
    );
}

#[test]
fn parse_usn_records_handles_v2_followed_by_v3() {
    let r2 = usn_record_v2(1, 5, 10, TS_2024_01_01, 0x100, FILE_ATTRIBUTE_ARCHIVE, "a");
    let r3 = usn_record_v3(
        0x0000_0000_0000_0002,
        5,
        11,
        TS_2024_01_01,
        0x100,
        FILE_ATTRIBUTE_ARCHIVE,
        "b",
    );
    let mut buf = r2;
    buf.extend_from_slice(&r3);
    let parsed = parse_usn_records(&buf).expect("V2 seguido de V3");
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].name, "a");
    assert_eq!(parsed[1].name, "b");
    assert_eq!(parsed[1].file_id, 2);
}

#[test]
fn parse_usn_records_rejects_unknown_major_version() {
    let mut rec = valid_v2();
    put_u16_at(&mut rec, 4, 4);
    assert_corrupt(parse_usn_records(&rec));
}

#[test]
fn parse_usn_records_rejects_zero_length_record() {
    let buf = vec![0u8; 64];
    assert_corrupt(parse_usn_records(&buf));
}

#[test]
fn parse_usn_records_rejects_record_length_beyond_buffer() {
    let mut rec = valid_v2();
    let real = rec.len() as u32;
    put_u32_at(&mut rec, 0, real + 8);
    assert_corrupt(parse_usn_records(&rec));

    let mut rec2 = valid_v2();
    put_u32_at(&mut rec2, 0, 10);
    assert_corrupt(parse_usn_records(&rec2));
}

#[test]
fn parse_usn_records_rejects_truncated_record() {
    let rec = valid_v2();
    assert_corrupt(parse_usn_records(&rec[..rec.len() - 1]));
    assert_corrupt(parse_usn_records(&rec[..10]));
    assert_corrupt(parse_usn_records(&rec[..3]));
    // Basura de <4 bytes al final de un registro válido.
    let mut tail = valid_v2();
    tail.extend_from_slice(&[1, 2, 3]);
    assert_corrupt(parse_usn_records(&tail));
}

#[test]
fn parse_usn_records_rejects_odd_name_length() {
    let mut rec = valid_v2();
    let name_len = u16::from_le_bytes([rec[56], rec[57]]);
    assert!(name_len >= 2);
    put_u16_at(&mut rec, 56, name_len - 1);
    assert_corrupt(parse_usn_records(&rec));
}

#[test]
fn parse_usn_records_rejects_name_outside_record_bounds() {
    let mut rec = valid_v2();
    put_u16_at(&mut rec, 56, 0xFFF0);
    assert_corrupt(parse_usn_records(&rec));

    let mut rec2 = valid_v2();
    put_u16_at(&mut rec2, 58, 10);
    assert_corrupt(parse_usn_records(&rec2));
}
