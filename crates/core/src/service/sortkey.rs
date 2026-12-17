//! Fractional sort keys: a string that sorts between two others, so a row
//! moves without renumbering its neighbours. Base 62, no trailing '0'.

const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

fn idx(b: u8) -> usize {
    DIGITS.iter().position(|d| *d == b).expect("sort key digit")
}

fn midpoint(a: &[u8], b: Option<&[u8]>) -> Vec<u8> {
    if let Some(b) = b {
        let mut n = 0;
        while n < b.len() && a.get(n).copied().unwrap_or(b'0') == b[n] {
            n += 1;
        }
        if n > 0 {
            let mut out = b[..n].to_vec();
            out.extend(midpoint(a.get(n..).unwrap_or(&[]), Some(&b[n..])));
            return out;
        }
    }
    let da = a.first().map(|d| idx(*d)).unwrap_or(0);
    let db = b.map(|b| idx(b[0])).unwrap_or(DIGITS.len());
    if db - da > 1 {
        return vec![DIGITS[(da + db).div_ceil(2)]];
    }
    match b {
        Some(b) if b.len() > 1 => b[..1].to_vec(),
        _ => {
            let mut out = vec![DIGITS[da]];
            out.extend(midpoint(a.get(1..).unwrap_or(&[]), None));
            out
        }
    }
}

/// A key strictly between `a` and `b` (either may be open).
pub fn between(a: Option<&str>, b: Option<&str>) -> String {
    let a = a.unwrap_or("");
    if let Some(b) = b {
        assert!(a < b, "sort keys out of order: {a:?} >= {b:?}");
    }
    String::from_utf8(midpoint(a.as_bytes(), b.map(str::as_bytes))).expect("ascii")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_inserts_stay_ordered() {
        let mut keys = vec![between(None, None)];
        for _ in 0..200 {
            let k = between(keys.last().map(String::as_str), None);
            keys.push(k);
        }
        for _ in 0..200 {
            let k = between(None, keys.first().map(String::as_str));
            keys.insert(0, k);
        }
        // Repeatedly insert between the first two.
        for _ in 0..100 {
            let k = between(Some(&keys[0]), Some(&keys[1]));
            keys.insert(1, k);
        }
        for w in keys.windows(2) {
            assert!(w[0] < w[1], "{:?} !< {:?}", w[0], w[1]);
        }
        assert!(keys.iter().all(|k| !k.ends_with('0')));
    }
}
