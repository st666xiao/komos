use encoding_rs::{BIG5, GBK, SHIFT_JIS};
use std::io::Read;
use std::str::FromStr;
use zip::result::ZipError;
use zip::unstable::format::blocks::ZipCentralEntryBlock;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum NameEncoding {
    #[default]
    Cp437,
    ShiftJis,
    Gbk,
    Big5,
}

impl FromStr for NameEncoding {
    type Err = &'static str;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name.to_ascii_lowercase().as_str() {
            "cp437" => Ok(Self::Cp437),
            "shift-jis" | "shift_jis" => Ok(Self::ShiftJis),
            "gbk" => Ok(Self::Gbk),
            "big5" => Ok(Self::Big5),
            _ => Err("unknown ZIP filename encoding"),
        }
    }
}

pub(super) fn read_name(
    reader: &mut impl Read,
    encoding: NameEncoding,
) -> Result<(String, Vec<u8>), ZipError> {
    // zip's name_raw can already have been replaced by a Unicode Path extra field.
    let header = ZipCentralEntryBlock::parse(reader)?;
    let mut raw = vec![0; usize::from(header.file_name_length)];
    reader.read_exact(&mut raw)?;
    if header.flags & (1 << 11) != 0
        && let Ok(name) = std::str::from_utf8(&raw)
    {
        return Ok((name.to_owned(), raw));
    }
    let mut extra = vec![0; usize::from(header.extra_field_length)];
    reader.read_exact(&mut extra)?;
    let name = unicode_path(&raw, &extra)
        .map(str::to_owned)
        .unwrap_or_else(|| decode(&raw, encoding));
    Ok((name, raw))
}

fn unicode_path<'a>(raw: &[u8], mut extra: &'a [u8]) -> Option<&'a str> {
    while let [lo, hi, size_lo, size_hi, rest @ ..] = extra {
        let size = usize::from(u16::from_le_bytes([*size_lo, *size_hi]));
        let (field, remaining) = rest.split_at_checked(size)?;
        extra = remaining;
        if [*lo, *hi] == [0x75, 0x70]
            && let [1, c0, c1, c2, c3, name @ ..] = field
            && u32::from_le_bytes([*c0, *c1, *c2, *c3]) == crc32fast::hash(raw)
            && let Ok(name) = std::str::from_utf8(name)
        {
            return Some(name);
        }
    }
    None
}

fn decode(raw: &[u8], encoding: NameEncoding) -> String {
    let legacy = match encoding {
        NameEncoding::Cp437 => None,
        NameEncoding::ShiftJis => Some(SHIFT_JIS),
        NameEncoding::Gbk => Some(GBK),
        NameEncoding::Big5 => Some(BIG5),
    };
    if let Some(decoded) =
        legacy.and_then(|codec| codec.decode_without_bom_handling_and_without_replacement(raw))
    {
        return decoded.into_owned();
    }
    raw.iter()
        .map(|&byte| {
            if byte.is_ascii() {
                char::from(byte)
            } else {
                CP437[usize::from(byte - 128)]
            }
        })
        .collect()
}

const CP437: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ',
    'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ',
    'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕',
    '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦',
    '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐',
    '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±',
    '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];
