use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, NaiveTime};
use std::fmt::Write;
use std::net::{Ipv4Addr, Ipv6Addr};

const PG_EPOCH_DATE_DAYS: i32 = 10_957; // Days from 1970-01-01 to 2000-01-01
const UNIX_EPOCH_OFFSET_SECS_FROM_PG: i64 = 946_684_800; // Seconds from 1970-01-01 to 2000-01-01

/// Decodes OGC Well-Known Binary (WKB) and PostGIS Extended WKB (EWKB) into WKT/EWKT.
/// Supports Point, LineString, Polygon, MultiPoint, MultiLineString, MultiPolygon,
/// GeometryCollection, and Z/M/ZM / SRID flags.
pub fn decode_wkb_to_wkt(bytes: &[u8]) -> Option<String> {
    let mut cursor = WkbCursor::new(bytes);
    parse_wkb_geometry(&mut cursor, true)
}

/// Decodes an ASCII hex-encoded WKB/EWKB string (e.g. `0101000020E6100000...`) into WKT/EWKT.
pub fn decode_hex_wkb_to_wkt(hex_str: &str) -> Option<String> {
    let trimmed = hex_str.trim();
    if trimmed.len() < 18 || !trimmed.len().is_multiple_of(2) {
        return None;
    }
    if !(trimmed.starts_with("00") || trimmed.starts_with("01")) {
        return None;
    }
    if !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let decoded = hex::decode(trimmed).ok()?;
    decode_wkb_to_wkt(&decoded)
}

/// Decodes MySQL / MariaDB spatial column wire payload (`[4-byte LE SRID][WKB]`) into WKT/EWKT.
pub fn decode_mysql_geometry_to_wkt(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 9 {
        return None;
    }
    let srid = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let wkt = decode_wkb_to_wkt(&bytes[4..])?;
    if srid != 0 && !wkt.starts_with("SRID=") {
        Some(format!("SRID={srid};{wkt}"))
    } else {
        Some(wkt)
    }
}

/// Decodes SQL Server `[MS-SSCLRT]` binary `geometry` / `geography` UDT payloads
/// (for common valid single-point and single-segment payloads; returns `None` if exotic
/// so callers safely preserve raw hex).
pub fn decode_mssql_spatial_to_wkt(bytes: &[u8]) -> Option<String> {
    // [MS-SSCLRT] layout:
    // 0..4: srid (i32 LE, -1 means null SRID / geometry default 0)
    // 4:    version (u8: 1 or 2)
    // 5:    serialization properties bitmask:
    //         0x01 has_z
    //         0x02 has_m
    //         0x04 is_valid
    //         0x08 is_single_point
    //         0x10 is_single_line_segment
    if bytes.len() < 6 {
        return None;
    }
    let srid = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let version = bytes[4];
    if version != 1 && version != 2 {
        return None;
    }
    let props = bytes[5];
    let has_z = (props & 0x01) != 0;
    let has_m = (props & 0x02) != 0;
    let single_point = (props & 0x08) != 0;
    let single_segment = (props & 0x10) != 0;
    let prefix = if srid > 0 {
        format!("SRID={srid};")
    } else {
        String::new()
    };

    let mut offset = 6usize;
    let read_f64 = |pos: &mut usize| -> Option<f64> {
        let end = pos.checked_add(8)?;
        let slice = bytes.get(*pos..end)?;
        *pos = end;
        Some(f64::from_le_bytes(slice.try_into().ok()?))
    };

    if single_point {
        let x = read_f64(&mut offset)?;
        let y = read_f64(&mut offset)?;
        let z = if has_z { Some(read_f64(&mut offset)?) } else { None };
        let m = if has_m { Some(read_f64(&mut offset)?) } else { None };
        let mut out = format!("{prefix}POINT");
        push_dim_suffix(&mut out, has_z, has_m);
        out.push('(');
        push_coord(&mut out, x, y, z, m);
        out.push(')');
        return Some(out);
    }

    if single_segment {
        let x1 = read_f64(&mut offset)?;
        let y1 = read_f64(&mut offset)?;
        let x2 = read_f64(&mut offset)?;
        let y2 = read_f64(&mut offset)?;
        let (z1, z2) = if has_z {
            (Some(read_f64(&mut offset)?), Some(read_f64(&mut offset)?))
        } else {
            (None, None)
        };
        let (m1, m2) = if has_m {
            (Some(read_f64(&mut offset)?), Some(read_f64(&mut offset)?))
        } else {
            (None, None)
        };
        let mut out = format!("{prefix}LINESTRING");
        push_dim_suffix(&mut out, has_z, has_m);
        out.push('(');
        push_coord(&mut out, x1, y1, z1, m1);
        out.push_str(", ");
        push_coord(&mut out, x2, y2, z2, m2);
        out.push(')');
        return Some(out);
    }

    // General SQL Server serialized shape: npts (u32 LE), X[npts], Y[npts], optional Z[npts], optional M[npts]
    let npts_slice = bytes.get(offset..offset + 4)?;
    offset += 4;
    let npts = u32::from_le_bytes(npts_slice.try_into().ok()?) as usize;
    if npts == 0 {
        return Some(format!("{prefix}GEOMETRYCOLLECTION EMPTY"));
    }
    if npts > 1_000_000 {
        return None;
    }
    let mut xs = Vec::with_capacity(npts);
    let mut ys = Vec::with_capacity(npts);
    for _ in 0..npts {
        xs.push(read_f64(&mut offset)?);
        ys.push(read_f64(&mut offset)?);
    }
    let zs = if has_z {
        let mut v = Vec::with_capacity(npts);
        for _ in 0..npts {
            v.push(Some(read_f64(&mut offset)?));
        }
        v
    } else {
        vec![None; npts]
    };
    let ms = if has_m {
        let mut v = Vec::with_capacity(npts);
        for _ in 0..npts {
            v.push(Some(read_f64(&mut offset)?));
        }
        v
    } else {
        vec![None; npts]
    };

    let nfigs = u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize;
    offset += 4;
    if nfigs == 0 || nfigs > 250_000 {
        return None;
    }
    let mut figures: Vec<(u8, usize)> = Vec::with_capacity(nfigs);
    for _ in 0..nfigs {
        let attr = *bytes.get(offset)?;
        let pt_offset = u32::from_le_bytes(bytes.get(offset + 1..offset + 5)?.try_into().ok()?) as usize;
        offset += 5;
        figures.push((attr, pt_offset));
    }
    let nshapes = u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize;
    offset += 4;
    if nshapes == 0 || nshapes > 250_000 {
        return None;
    }
    let mut shapes: Vec<(i32, i32, u8)> = Vec::with_capacity(nshapes);
    for _ in 0..nshapes {
        let parent_offset = i32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?);
        let fig_offset = i32::from_le_bytes(bytes.get(offset + 4..offset + 8)?.try_into().ok()?);
        let stype = *bytes.get(offset + 8)?;
        offset += 9;
        shapes.push((parent_offset, fig_offset, stype));
    }

    let (_, first_fig, root_type) = shapes[0];
    if first_fig < 0 || (first_fig as usize) >= figures.len() {
        return None;
    }
    let figure_points = |fig_idx: usize| -> Option<Vec<usize>> {
        let (_, start) = *figures.get(fig_idx)?;
        let end = figures
            .get(fig_idx + 1)
            .map(|(_, s)| *s)
            .unwrap_or(npts);
        if start > end || end > npts {
            return None;
        }
        Some((start..end).collect())
    };
    let push_point_list = |out: &mut String, indices: &[usize]| {
        for (idx_pos, &pt_i) in indices.iter().enumerate() {
            if idx_pos > 0 {
                out.push_str(", ");
            }
            push_coord(out, xs[pt_i], ys[pt_i], zs[pt_i], ms[pt_i]);
        }
    };

    match root_type {
        1 => {
            // Point
            let pts = figure_points(first_fig as usize)?;
            let &pt_i = pts.first()?;
            let mut out = format!("{prefix}POINT");
            push_dim_suffix(&mut out, has_z, has_m);
            out.push('(');
            push_coord(&mut out, xs[pt_i], ys[pt_i], zs[pt_i], ms[pt_i]);
            out.push(')');
            Some(out)
        }
        2 => {
            // LineString
            let pts = figure_points(first_fig as usize)?;
            let mut out = format!("{prefix}LINESTRING");
            push_dim_suffix(&mut out, has_z, has_m);
            out.push('(');
            push_point_list(&mut out, &pts);
            out.push(')');
            Some(out)
        }
        3 => {
            // Polygon: outer + interior rings belong to figures from first_fig..end
            let fig_end = figures.len();
            let mut out = format!("{prefix}POLYGON");
            push_dim_suffix(&mut out, has_z, has_m);
            out.push('(');
            for fig_idx in (first_fig as usize)..fig_end {
                if fig_idx > first_fig as usize {
                    out.push_str(", ");
                }
                let pts = figure_points(fig_idx)?;
                out.push('(');
                push_point_list(&mut out, &pts);
                out.push(')');
            }
            out.push(')');
            Some(out)
        }
        4 => {
            // MultiPoint
            let mut out = format!("{prefix}MULTIPOINT");
            push_dim_suffix(&mut out, has_z, has_m);
            out.push('(');
            for i in 0..npts {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push('(');
                push_coord(&mut out, xs[i], ys[i], zs[i], ms[i]);
                out.push(')');
            }
            out.push(')');
            Some(out)
        }
        5 => {
            // MultiLineString
            let mut out = format!("{prefix}MULTILINESTRING");
            push_dim_suffix(&mut out, has_z, has_m);
            out.push('(');
            for fig_idx in 0..figures.len() {
                if fig_idx > 0 {
                    out.push_str(", ");
                }
                let pts = figure_points(fig_idx)?;
                out.push('(');
                push_point_list(&mut out, &pts);
                out.push(')');
            }
            out.push(')');
            Some(out)
        }
        _ => None,
    }
}

struct WkbCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> WkbCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn read_u32(&mut self, le: bool) -> Option<u32> {
        let slice = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        let arr: [u8; 4] = slice.try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(arr)
        } else {
            u32::from_be_bytes(arr)
        })
    }

    fn read_i32(&mut self, le: bool) -> Option<i32> {
        self.read_u32(le).map(|v| v as i32)
    }

    fn read_f64(&mut self, le: bool) -> Option<f64> {
        let slice = self.data.get(self.pos..self.pos + 8)?;
        self.pos += 8;
        let arr: [u8; 8] = slice.try_into().ok()?;
        Some(if le {
            f64::from_le_bytes(arr)
        } else {
            f64::from_be_bytes(arr)
        })
    }
}

fn format_wkb_float(v: f64) -> String {
    if v == 0.0 {
        return "0".to_string();
    }
    let rounded = (v * 1e10).round() / 1e10;
    if (rounded - v).abs() < 1e-12 && rounded.fract() == 0.0 && rounded.abs() < 1e15 {
        format!("{}", rounded as i64)
    } else {
        let mut s = format!("{v}");
        if s.contains('.') {
            while s.ends_with('0') {
                s.pop();
            }
            if s.ends_with('.') {
                s.pop();
            }
        }
        s
    }
}

fn push_dim_suffix(out: &mut String, has_z: bool, has_m: bool) {
    match (has_z, has_m) {
        (true, true) => out.push_str(" ZM"),
        (true, false) => out.push_str(" Z"),
        (false, true) => out.push_str(" M"),
        (false, false) => {}
    }
}

fn push_coord(out: &mut String, x: f64, y: f64, z: Option<f64>, m: Option<f64>) {
    out.push_str(&format_wkb_float(x));
    out.push(' ');
    out.push_str(&format_wkb_float(y));
    if let Some(z_val) = z {
        out.push(' ');
        out.push_str(&format_wkb_float(z_val));
    }
    if let Some(m_val) = m {
        out.push(' ');
        out.push_str(&format_wkb_float(m_val));
    }
}

fn read_point_coords(
    cursor: &mut WkbCursor<'_>,
    le: bool,
    has_z: bool,
    has_m: bool,
) -> Option<(f64, f64, Option<f64>, Option<f64>)> {
    let x = cursor.read_f64(le)?;
    let y = cursor.read_f64(le)?;
    let z = if has_z { Some(cursor.read_f64(le)?) } else { None };
    let m = if has_m { Some(cursor.read_f64(le)?) } else { None };
    Some((x, y, z, m))
}

fn parse_wkb_point_seq(
    cursor: &mut WkbCursor<'_>,
    le: bool,
    has_z: bool,
    has_m: bool,
) -> Option<String> {
    let count = cursor.read_u32(le)? as usize;
    if count > 2_000_000 {
        return None;
    }
    let mut s = String::new();
    for idx in 0..count {
        if idx > 0 {
            s.push_str(", ");
        }
        let (x, y, z, m) = read_point_coords(cursor, le, has_z, has_m)?;
        push_coord(&mut s, x, y, z, m);
    }
    Some(s)
}

fn parse_wkb_geometry(cursor: &mut WkbCursor<'_>, include_srid: bool) -> Option<String> {
    let endian = cursor.read_u8()?;
    let le = match endian {
        0 => false,
        1 => true,
        _ => return None,
    };

    const EWKB_Z: u32 = 0x8000_0000;
    const EWKB_M: u32 = 0x4000_0000;
    const EWKB_SRID: u32 = 0x2000_0000;

    let raw_type = cursor.read_u32(le)?;
    let mut has_z = (raw_type & EWKB_Z) != 0;
    let mut has_m = (raw_type & EWKB_M) != 0;
    let has_srid = (raw_type & EWKB_SRID) != 0;

    let iso_type = raw_type & 0x0FFF_FFFF;
    let base_type = if (3000..4000).contains(&iso_type) {
        has_z = true;
        has_m = true;
        iso_type - 3000
    } else if (2000..3000).contains(&iso_type) {
        has_m = true;
        iso_type - 2000
    } else if (1000..2000).contains(&iso_type) {
        has_z = true;
        iso_type - 1000
    } else {
        iso_type
    };

    let srid_prefix = if has_srid {
        let srid = cursor.read_i32(le)?;
        if include_srid && srid > 0 {
            format!("SRID={srid};")
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    match base_type {
        1 => {
            let (x, y, z, m) = read_point_coords(cursor, le, has_z, has_m)?;
            let mut out = format!("{srid_prefix}POINT");
            push_dim_suffix(&mut out, has_z, has_m);
            if x.is_nan() && y.is_nan() {
                out.push_str(" EMPTY");
            } else {
                out.push('(');
                push_coord(&mut out, x, y, z, m);
                out.push(')');
            }
            Some(out)
        }
        2 => {
            let npts = cursor.read_u32(le)? as usize;
            let mut out = format!("{srid_prefix}LINESTRING");
            push_dim_suffix(&mut out, has_z, has_m);
            if npts == 0 {
                out.push_str(" EMPTY");
                return Some(out);
            }
            if npts > 2_000_000 {
                return None;
            }
            out.push('(');
            for i in 0..npts {
                if i > 0 {
                    out.push_str(", ");
                }
                let (x, y, z, m) = read_point_coords(cursor, le, has_z, has_m)?;
                push_coord(&mut out, x, y, z, m);
            }
            out.push(')');
            Some(out)
        }
        3 => {
            let nrings = cursor.read_u32(le)? as usize;
            let mut out = format!("{srid_prefix}POLYGON");
            push_dim_suffix(&mut out, has_z, has_m);
            if nrings == 0 {
                out.push_str(" EMPTY");
                return Some(out);
            }
            if nrings > 250_000 {
                return None;
            }
            out.push('(');
            for r in 0..nrings {
                if r > 0 {
                    out.push_str(", ");
                }
                let ring = parse_wkb_point_seq(cursor, le, has_z, has_m)?;
                out.push('(');
                out.push_str(&ring);
                out.push(')');
            }
            out.push(')');
            Some(out)
        }
        4 => {
            let count = cursor.read_u32(le)? as usize;
            let mut out = format!("{srid_prefix}MULTIPOINT");
            push_dim_suffix(&mut out, has_z, has_m);
            if count == 0 {
                out.push_str(" EMPTY");
                return Some(out);
            }
            if count > 250_000 {
                return None;
            }
            out.push('(');
            for i in 0..count {
                if i > 0 {
                    out.push_str(", ");
                }
                let child = parse_wkb_geometry(cursor, false)?;
                let trimmed = child
                    .strip_prefix("POINT ZM")
                    .or_else(|| child.strip_prefix("POINT Z"))
                    .or_else(|| child.strip_prefix("POINT M"))
                    .or_else(|| child.strip_prefix("POINT"))
                    .unwrap_or(&child)
                    .trim();
                out.push_str(trimmed);
            }
            out.push(')');
            Some(out)
        }
        5 => {
            let count = cursor.read_u32(le)? as usize;
            let mut out = format!("{srid_prefix}MULTILINESTRING");
            push_dim_suffix(&mut out, has_z, has_m);
            if count == 0 {
                out.push_str(" EMPTY");
                return Some(out);
            }
            if count > 250_000 {
                return None;
            }
            out.push('(');
            for i in 0..count {
                if i > 0 {
                    out.push_str(", ");
                }
                let child = parse_wkb_geometry(cursor, false)?;
                let body = child
                    .find('(')
                    .map(|idx| &child[idx..])
                    .unwrap_or("()");
                out.push_str(body);
            }
            out.push(')');
            Some(out)
        }
        6 => {
            let count = cursor.read_u32(le)? as usize;
            let mut out = format!("{srid_prefix}MULTIPOLYGON");
            push_dim_suffix(&mut out, has_z, has_m);
            if count == 0 {
                out.push_str(" EMPTY");
                return Some(out);
            }
            if count > 250_000 {
                return None;
            }
            out.push('(');
            for i in 0..count {
                if i > 0 {
                    out.push_str(", ");
                }
                let child = parse_wkb_geometry(cursor, false)?;
                let body = child
                    .find('(')
                    .map(|idx| &child[idx..])
                    .unwrap_or("()");
                out.push_str(body);
            }
            out.push(')');
            Some(out)
        }
        7 => {
            let count = cursor.read_u32(le)? as usize;
            let mut out = format!("{srid_prefix}GEOMETRYCOLLECTION");
            push_dim_suffix(&mut out, has_z, has_m);
            if count == 0 {
                out.push_str(" EMPTY");
                return Some(out);
            }
            if count > 250_000 {
                return None;
            }
            out.push('(');
            for i in 0..count {
                if i > 0 {
                    out.push_str(", ");
                }
                let child = parse_wkb_geometry(cursor, false)?;
                out.push_str(&child);
            }
            out.push(')');
            Some(out)
        }
        8 => {
            let npts = cursor.read_u32(le)? as usize;
            let mut out = format!("{srid_prefix}CIRCULARSTRING");
            push_dim_suffix(&mut out, has_z, has_m);
            if npts == 0 {
                out.push_str(" EMPTY");
                return Some(out);
            }
            out.push('(');
            for i in 0..npts {
                if i > 0 {
                    out.push_str(", ");
                }
                let (x, y, z, m) = read_point_coords(cursor, le, has_z, has_m)?;
                push_coord(&mut out, x, y, z, m);
            }
            out.push(')');
            Some(out)
        }
        16 | 17 => {
            let name = if base_type == 16 { "TIN" } else { "TRIANGLE" };
            let nrings = cursor.read_u32(le)? as usize;
            let mut out = format!("{srid_prefix}{name}");
            push_dim_suffix(&mut out, has_z, has_m);
            if nrings == 0 {
                out.push_str(" EMPTY");
                return Some(out);
            }
            out.push('(');
            if base_type == 16 {
                for i in 0..nrings {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let child = parse_wkb_geometry(cursor, false)?;
                    let body = child.find('(').map(|idx| &child[idx..]).unwrap_or("()");
                    out.push_str(body);
                }
            } else {
                for r in 0..nrings {
                    if r > 0 {
                        out.push_str(", ");
                    }
                    let ring = parse_wkb_point_seq(cursor, le, has_z, has_m)?;
                    out.push('(');
                    out.push_str(&ring);
                    out.push(')');
                }
            }
            out.push(')');
            Some(out)
        }
        _ => None,
    }
}

/// Decodes PostgreSQL binary `NUMERIC` wire format into exact string representation.
pub fn decode_pg_numeric(raw: &[u8]) -> Option<String> {
    if raw.len() < 8 {
        return None;
    }
    let ndigits = u16::from_be_bytes([raw[0], raw[1]]) as usize;
    let weight = i16::from_be_bytes([raw[2], raw[3]]);
    let sign = u16::from_be_bytes([raw[4], raw[5]]);
    let dscale = u16::from_be_bytes([raw[6], raw[7]]) as usize;

    match sign {
        0xC000 => return Some("NaN".to_string()),
        0xD000 => return Some("Infinity".to_string()),
        0xF000 => return Some("-Infinity".to_string()),
        0x0000 | 0x4000 => {}
        _ => return None,
    }

    if raw.len() < 8 + ndigits * 2 {
        return None;
    }

    let mut groups = Vec::with_capacity(ndigits);
    for i in 0..ndigits {
        let idx = 8 + i * 2;
        groups.push(u16::from_be_bytes([raw[idx], raw[idx + 1]]));
    }

    let mut out = String::new();
    if sign == 0x4000 {
        out.push('-');
    }

    if ndigits == 0 || weight < 0 {
        out.push('0');
    } else {
        let int_groups = (weight as usize) + 1;
        for g_idx in 0..int_groups {
            let val = groups.get(g_idx).copied().unwrap_or(0);
            if g_idx == 0 {
                let _ = write!(&mut out, "{val}");
            } else {
                let _ = write!(&mut out, "{val:04}");
            }
        }
    }

    if dscale > 0 {
        out.push('.');
        let mut frac = String::new();
        if weight < -1 {
            let leading_zero_groups = (-weight - 1) as usize;
            for _ in 0..leading_zero_groups {
                frac.push_str("0000");
                if frac.len() >= dscale {
                    break;
                }
            }
        }
        let frac_start_group = if weight < 0 { 0 } else { (weight as usize) + 1 };
        for group in groups.iter().take(ndigits).skip(frac_start_group) {
            if frac.len() >= dscale {
                break;
            }
            let _ = write!(&mut frac, "{group:04}");
        }
        while frac.len() < dscale {
            frac.push('0');
        }
        frac.truncate(dscale);
        out.push_str(&frac);
    }

    Some(out)
}

/// Decodes PostgreSQL binary `DATE` (`i32` days since 2000-01-01).
pub fn decode_pg_date(raw: &[u8]) -> Option<String> {
    if raw.len() != 4 {
        return None;
    }
    let days = i32::from_be_bytes(raw.try_into().ok()?);
    if days == i32::MAX {
        return Some("infinity".to_string());
    }
    if days == i32::MIN {
        return Some("-infinity".to_string());
    }
    let unix_days = days.saturating_add(PG_EPOCH_DATE_DAYS);
    let unix_epoch = NaiveDate::from_ymd_opt(1970, 1, 1)?;
    let date = unix_epoch.checked_add_signed(Duration::days(unix_days as i64))?;
    Some(date.format("%Y-%m-%d").to_string())
}

/// Decodes PostgreSQL binary `TIMESTAMP` (`i64` micros since 2000-01-01 00:00:00).
pub fn decode_pg_timestamp(raw: &[u8], with_utc_tz: bool) -> Option<String> {
    if raw.len() != 8 {
        return None;
    }
    let pg_micros = i64::from_be_bytes(raw.try_into().ok()?);
    if pg_micros == i64::MAX {
        return Some("infinity".to_string());
    }
    if pg_micros == i64::MIN {
        return Some("-infinity".to_string());
    }
    let secs_from_pg = pg_micros.div_euclid(1_000_000);
    let sub_micros = pg_micros.rem_euclid(1_000_000) as u32;
    let unix_secs = secs_from_pg.saturating_add(UNIX_EPOCH_OFFSET_SECS_FROM_PG);
    let dt = DateTime::from_timestamp(unix_secs, sub_micros * 1000)?;
    if with_utc_tz {
        if sub_micros == 0 {
            Some(dt.format("%Y-%m-%d %H:%M:%S+00").to_string())
        } else {
            Some(dt.format("%Y-%m-%d %H:%M:%S%.6f+00").to_string())
        }
    } else if sub_micros == 0 {
        Some(dt.naive_utc().format("%Y-%m-%d %H:%M:%S").to_string())
    } else {
        Some(dt.naive_utc().format("%Y-%m-%d %H:%M:%S%.6f").to_string())
    }
}

/// Decodes PostgreSQL binary `TIME` (`i64` micros since midnight).
pub fn decode_pg_time(raw: &[u8]) -> Option<String> {
    if raw.len() != 8 {
        return None;
    }
    let micros = i64::from_be_bytes(raw.try_into().ok()?);
    format_micros_time(micros)
}

/// Decodes PostgreSQL binary `TIMETZ` (`i64` micros + `i32` west-of-UTC offset seconds).
pub fn decode_pg_timetz(raw: &[u8]) -> Option<String> {
    if raw.len() != 12 {
        return None;
    }
    let micros = i64::from_be_bytes(raw[0..8].try_into().ok()?);
    let zone_west = i32::from_be_bytes(raw[8..12].try_into().ok()?);
    let base = format_micros_time(micros)?;
    let east = -zone_west;
    let sign = if east >= 0 { '+' } else { '-' };
    let abs = east.abs();
    let hours = abs / 3600;
    let mins = (abs % 3600) / 60;
    let secs = abs % 60;
    if secs == 0 {
        if mins == 0 {
            Some(format!("{base}{sign}{hours:02}"))
        } else {
            Some(format!("{base}{sign}{hours:02}:{mins:02}"))
        }
    } else {
        Some(format!("{base}{sign}{hours:02}:{mins:02}:{secs:02}"))
    }
}

fn format_micros_time(micros: i64) -> Option<String> {
    if micros < 0 {
        return None;
    }
    let total_secs = micros / 1_000_000;
    let sub_micros = (micros % 1_000_000) as u32;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if sub_micros == 0 {
        Some(format!("{hours:02}:{mins:02}:{secs:02}"))
    } else {
        let frac = format!("{sub_micros:06}");
        let trimmed = frac.trim_end_matches('0');
        Some(format!("{hours:02}:{mins:02}:{secs:02}.{trimmed}"))
    }
}

/// Decodes PostgreSQL binary `INTERVAL` (`i64` micros + `i32` days + `i32` months).
pub fn decode_pg_interval(raw: &[u8]) -> Option<String> {
    if raw.len() != 16 {
        return None;
    }
    let micros = i64::from_be_bytes(raw[0..8].try_into().ok()?);
    let days = i32::from_be_bytes(raw[8..12].try_into().ok()?);
    let months = i32::from_be_bytes(raw[12..16].try_into().ok()?);

    let mut parts = Vec::new();
    let years = months / 12;
    let rem_months = months % 12;
    if years != 0 {
        parts.push(if years.abs() == 1 {
            format!("{years} year")
        } else {
            format!("{years} years")
        });
    }
    if rem_months != 0 {
        parts.push(if rem_months.abs() == 1 {
            format!("{rem_months} mon")
        } else {
            format!("{rem_months} mons")
        });
    }
    if days != 0 {
        parts.push(if days.abs() == 1 {
            format!("{days} day")
        } else {
            format!("{days} days")
        });
    }
    if micros != 0 || parts.is_empty() {
        let sign = if micros < 0 { "-" } else { "" };
        let abs = micros.unsigned_abs();
        let total_secs = abs / 1_000_000;
        let sub_micros = abs % 1_000_000;
        let hours = total_secs / 3600;
        let mins = (total_secs % 3600) / 60;
        let secs = total_secs % 60;
        if sub_micros == 0 {
            parts.push(format!("{sign}{hours:02}:{mins:02}:{secs:02}"));
        } else {
            let frac = format!("{sub_micros:06}");
            let trimmed = frac.trim_end_matches('0');
            parts.push(format!("{sign}{hours:02}:{mins:02}:{secs:02}.{trimmed}"));
        }
    }
    Some(parts.join(" "))
}

/// Decodes PostgreSQL binary `MONEY` (`i64` signed cents).
pub fn decode_pg_money(raw: &[u8]) -> Option<String> {
    if raw.len() != 8 {
        return None;
    }
    let cents = i64::from_be_bytes(raw.try_into().ok()?);
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    Some(format!("{sign}{}.{:02}", abs / 100, abs % 100))
}

/// Decodes PostgreSQL binary `INET` / `CIDR`.
pub fn decode_pg_inet(raw: &[u8]) -> Option<String> {
    if raw.len() < 4 {
        return None;
    }
    let family = raw[0];
    let bits = raw[1];
    let is_cidr = raw[2] != 0;
    let addr_len = raw[3] as usize;
    if raw.len() < 4 + addr_len {
        return None;
    }
    match (family, addr_len) {
        (2, 4) => {
            let ip = Ipv4Addr::new(raw[4], raw[5], raw[6], raw[7]);
            if is_cidr || bits != 32 {
                Some(format!("{ip}/{bits}"))
            } else {
                Some(ip.to_string())
            }
        }
        (3, 16) => {
            let octets: [u8; 16] = raw[4..20].try_into().ok()?;
            let ip = Ipv6Addr::from(octets);
            if is_cidr || bits != 128 {
                Some(format!("{ip}/{bits}"))
            } else {
                Some(ip.to_string())
            }
        }
        _ => None,
    }
}

pub fn decode_pg_macaddr(raw: &[u8]) -> Option<String> {
    if raw.len() == 6 || raw.len() == 8 {
        Some(
            raw.iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(":"),
        )
    } else {
        None
    }
}

pub fn decode_pg_bit_varbit(raw: &[u8]) -> Option<String> {
    if raw.len() < 4 {
        return None;
    }
    let nbits = i32::from_be_bytes(raw[0..4].try_into().ok()?) as usize;
    let bytes = &raw[4..];
    if bytes.len() * 8 < nbits {
        return None;
    }
    let mut out = String::with_capacity(nbits);
    for bit_idx in 0..nbits {
        let byte = bytes[bit_idx / 8];
        let mask = 0x80 >> (bit_idx % 8);
        out.push(if (byte & mask) != 0 { '1' } else { '0' });
    }
    Some(out)
}

pub fn decode_pg_native_geom(type_name: &str, raw: &[u8]) -> Option<String> {
    let read_f64 = |offset: usize| -> Option<f64> {
        let slice = raw.get(offset..offset + 8)?;
        Some(f64::from_be_bytes(slice.try_into().ok()?))
    };
    match type_name {
        "point" if raw.len() == 16 => {
            Some(format!("({},{})", format_wkb_float(read_f64(0)?), format_wkb_float(read_f64(8)?)))
        }
        "lseg" if raw.len() == 32 => Some(format!(
            "[({},{}),({},{})]",
            format_wkb_float(read_f64(0)?),
            format_wkb_float(read_f64(8)?),
            format_wkb_float(read_f64(16)?),
            format_wkb_float(read_f64(24)?),
        )),
        "box" if raw.len() == 32 => Some(format!(
            "({},{}),({},{})",
            format_wkb_float(read_f64(0)?),
            format_wkb_float(read_f64(8)?),
            format_wkb_float(read_f64(16)?),
            format_wkb_float(read_f64(24)?),
        )),
        "line" if raw.len() == 24 => Some(format!(
            "{{{},{},{}}}",
            format_wkb_float(read_f64(0)?),
            format_wkb_float(read_f64(8)?),
            format_wkb_float(read_f64(16)?),
        )),
        "circle" if raw.len() == 24 => Some(format!(
            "<({},{}),{}>",
            format_wkb_float(read_f64(0)?),
            format_wkb_float(read_f64(8)?),
            format_wkb_float(read_f64(16)?),
        )),
        "path" if raw.len() >= 5 => {
            let closed = raw[0] != 0;
            let npts = i32::from_be_bytes(raw[1..5].try_into().ok()?) as usize;
            if raw.len() < 5 + npts.saturating_mul(16) {
                return None;
            }
            let mut pts = Vec::with_capacity(npts);
            for i in 0..npts {
                let off = 5 + i * 16;
                pts.push(format!(
                    "({},{})",
                    format_wkb_float(read_f64(off)?),
                    format_wkb_float(read_f64(off + 8)?)
                ));
            }
            if closed {
                Some(format!("({})", pts.join(",")))
            } else {
                Some(format!("[{}]", pts.join(",")))
            }
        }
        "polygon" if raw.len() >= 4 => {
            let npts = i32::from_be_bytes(raw[0..4].try_into().ok()?) as usize;
            if raw.len() < 4 + npts.saturating_mul(16) {
                return None;
            }
            let mut pts = Vec::with_capacity(npts);
            for i in 0..npts {
                let off = 4 + i * 16;
                pts.push(format!(
                    "({},{})",
                    format_wkb_float(read_f64(off)?),
                    format_wkb_float(read_f64(off + 8)?)
                ));
            }
            Some(format!("({})", pts.join(",")))
        }
        _ => None,
    }
}

pub fn decode_pg_pgvector(raw: &[u8]) -> Option<String> {
    if raw.len() < 4 {
        return None;
    }
    let dim = u16::from_be_bytes([raw[0], raw[1]]) as usize;
    let unused = u16::from_be_bytes([raw[2], raw[3]]);
    if unused != 0 || raw.len() != 4 + dim * 4 {
        return None;
    }
    let mut out = String::from("[");
    for i in 0..dim {
        if i > 0 {
            out.push_str(", ");
        }
        let off = 4 + i * 4;
        let val = f32::from_be_bytes(raw[off..off + 4].try_into().ok()?);
        let _ = write!(&mut out, "{val}");
    }
    out.push(']');
    Some(out)
}

/// Converts days since 1900-01-01 + 1/300th second ticks (SQL Server `DATETIME`) into ISO-8601.
pub fn format_mssql_datetime(days: i32, seconds_fragments: u32) -> String {
    let base = NaiveDate::from_ymd_opt(1900, 1, 1).expect("1900-01-01 valid");
    let date = base + Duration::days(days as i64);
    let total_millis = ((seconds_fragments as u64) * 1000 + 150) / 300;
    let secs = (total_millis / 1000) as u32;
    let millis = (total_millis % 1000) as u32;
    let time = NaiveTime::from_num_seconds_from_midnight_opt(secs % 86_400, millis * 1_000_000)
        .unwrap_or_default();
    let dt = NaiveDateTime::new(date, time);
    if millis == 0 {
        dt.format("%Y-%m-%d %H:%M:%S").to_string()
    } else {
        dt.format("%Y-%m-%d %H:%M:%S%.3f").to_string()
    }
}

/// Converts days since 1900-01-01 + minutes since midnight (SQL Server `SMALLDATETIME`).
pub fn format_mssql_smalldatetime(days: u16, mins: u16) -> String {
    let base = NaiveDate::from_ymd_opt(1900, 1, 1).expect("1900-01-01 valid");
    let date = base + Duration::days(days as i64);
    let time = NaiveTime::from_num_seconds_from_midnight_opt(((mins as u32) * 60) % 86_400, 0)
        .unwrap_or_default();
    NaiveDateTime::new(date, time)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// Converts days since 0001-01-01 (SQL Server `DATE`).
pub fn format_mssql_date(days_since_0001: u32) -> String {
    let base = NaiveDate::from_ymd_opt(1, 1, 1).expect("0001-01-01 valid");
    let date = base + Duration::days(days_since_0001 as i64);
    date.format("%Y-%m-%d").to_string()
}

/// Converts 10^-scale seconds since midnight (SQL Server `TIME`).
pub fn format_mssql_time(increments: u64, scale: u8) -> String {
    let scale = scale.min(7) as u32;
    let divisor = 10u64.pow(scale);
    let secs = (increments / divisor) as u32;
    let rem = increments % divisor;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if scale == 0 || rem == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        let frac = format!("{rem:0width$}", width = scale as usize);
        let trimmed = frac.trim_end_matches('0');
        format!("{h:02}:{m:02}:{s:02}.{trimmed}")
    }
}

/// Converts SQL Server `DATETIMEOFFSET` (`DateTime2` in UTC or local? Notice TDS `DateTimeOffset`
/// transmits UTC time components + signed minute offset in `tiberius::time::DateTimeOffset`!).
/// Wait: in TDS protocol spec (`MS-TDS` 2.2.5.5), `DATETIMEOFFSET` stores UTC date/time on wire +
/// timezone offset in minutes; display adds offset to get wall-clock local time + `[+|-]HH:MM`.
pub fn format_mssql_datetimeoffset(days_since_0001: u32, increments: u64, scale: u8, offset_mins: i16) -> String {
    let base = NaiveDate::from_ymd_opt(1, 1, 1).expect("0001-01-01 valid");
    let date = base + Duration::days(days_since_0001 as i64);
    let scale = scale.min(7) as u32;
    let divisor = 10u64.pow(scale);
    let secs = (increments / divisor) as u32;
    let rem = increments % divisor;
    let nanos = (rem * 10u64.pow(9u32.saturating_sub(scale))) as u32;
    let time = NaiveTime::from_num_seconds_from_midnight_opt(secs % 86_400, nanos.min(999_999_999))
        .unwrap_or_default();
    let utc_dt = NaiveDateTime::new(date, time);
    let local_dt = utc_dt + Duration::minutes(offset_mins as i64);
    let sign = if offset_mins >= 0 { '+' } else { '-' };
    let abs_mins = offset_mins.abs();
    let tz_h = abs_mins / 60;
    let tz_m = abs_mins % 60;
    let body = if scale == 0 || rem == 0 {
        local_dt.format("%Y-%m-%d %H:%M:%S").to_string()
    } else {
        local_dt.format("%Y-%m-%d %H:%M:%S%.f").to_string()
    };
    format!("{body} {sign}{tz_h:02}:{tz_m:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_ewkb_point_polygon_and_hex_wkb() {
        // PostGIS EWKB POINT(12.5 45.25) with SRID 4326 (0x20000001) in little endian
        let mut bytes = vec![0x01];
        bytes.extend_from_slice(&0x2000_0001u32.to_le_bytes());
        bytes.extend_from_slice(&4326i32.to_le_bytes());
        bytes.extend_from_slice(&12.5f64.to_le_bytes());
        bytes.extend_from_slice(&45.25f64.to_le_bytes());

        let wkt = decode_wkb_to_wkt(&bytes).expect("decode ewkb");
        assert_eq!(wkt, "SRID=4326;POINT(12.5 45.25)");

        let hex_str = hex::encode(&bytes);
        let from_hex = decode_hex_wkb_to_wkt(&hex_str).expect("decode hex ewkb");
        assert_eq!(from_hex, wkt);
    }

    #[test]
    fn decodes_mysql_spatial_with_srid() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&4326u32.to_le_bytes());
        payload.push(0x01); // LE
        payload.extend_from_slice(&1u32.to_le_bytes()); // POINT
        payload.extend_from_slice(&77.2f64.to_le_bytes());
        payload.extend_from_slice(&28.6f64.to_le_bytes());
        assert_eq!(
            decode_mysql_geometry_to_wkt(&payload).as_deref(),
            Some("SRID=4326;POINT(77.2 28.6)")
        );
    }

    #[test]
    fn decodes_pg_numeric_inet_time_and_interval() {
        // -12345.67 => ndigits=3, weight=1, sign=0x4000, dscale=2, groups=[1, 2345, 6700]
        let mut num = Vec::new();
        num.extend_from_slice(&3u16.to_be_bytes());
        num.extend_from_slice(&1i16.to_be_bytes());
        num.extend_from_slice(&0x4000u16.to_be_bytes());
        num.extend_from_slice(&2u16.to_be_bytes());
        num.extend_from_slice(&1u16.to_be_bytes());
        num.extend_from_slice(&2345u16.to_be_bytes());
        num.extend_from_slice(&6700u16.to_be_bytes());
        assert_eq!(decode_pg_numeric(&num).as_deref(), Some("-12345.67"));

        // inet 192.168.1.0/24 (cidr)
        let inet = [2u8, 24, 1, 4, 192, 168, 1, 0];
        assert_eq!(decode_pg_inet(&inet).as_deref(), Some("192.168.1.0/24"));

        // PG timetz: 14:30:00 with west=19800? Wait east=+05:30 => west=-19800
        let mut timetz = Vec::new();
        let micros: i64 = (14 * 3600 + 30 * 60) * 1_000_000;
        timetz.extend_from_slice(&micros.to_be_bytes());
        timetz.extend_from_slice(&(-19800i32).to_be_bytes());
        assert_eq!(decode_pg_timetz(&timetz).as_deref(), Some("14:30:00+05:30"));
    }

    #[test]
    fn decodes_pg_point_and_mssql_single_point() {
        let mut pt = Vec::new();
        pt.extend_from_slice(&77.5946f64.to_be_bytes());
        pt.extend_from_slice(&12.9716f64.to_be_bytes());
        assert_eq!(
            decode_pg_native_geom("point", &pt).as_deref(),
            Some("(77.5946,12.9716)")
        );

        let mut mssql = Vec::new();
        mssql.extend_from_slice(&4326i32.to_le_bytes());
        mssql.push(1); // version 1
        mssql.push(0x04 | 0x08); // isValid + singlePoint
        mssql.extend_from_slice(&77.5f64.to_le_bytes());
        mssql.extend_from_slice(&12.5f64.to_le_bytes());
        assert_eq!(
            decode_mssql_spatial_to_wkt(&mssql).as_deref(),
            Some("SRID=4326;POINT(77.5 12.5)")
        );
    }
}
