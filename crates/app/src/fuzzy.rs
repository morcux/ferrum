//! Fuzzy matching for Quick Open / Command Palette, VS Code-flavored:
//! query characters must appear in order; matches in the file name beat
//! matches in the directory; contiguous and word-start matches score higher.

/// Score and matched byte offsets in `text`, or None if `query` doesn't match.
pub fn score(query: &str, text: &str) -> Option<(i64, Vec<usize>)> {
    let q: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    // Prefer matching entirely inside the last path segment (the file name).
    let name_start = text.rfind('/').map_or(0, |i| i + 1);
    if let Some((s, pos)) = subsequence(&q, text, name_start) {
        return Some((s + 1000 - text.len() as i64, pos));
    }
    let (s, pos) = subsequence(&q, text, 0)?;
    Some((s - text.len() as i64, pos))
}

fn is_word_start(text: &str, i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let prev = text[..i].chars().next_back().unwrap_or(' ');
    let cur = text[i..].chars().next().unwrap_or(' ');
    matches!(prev, '/' | '_' | '-' | '.' | ' ' | ':') || (prev.is_lowercase() && cur.is_uppercase())
}

fn subsequence(q: &[char], text: &str, from: usize) -> Option<(i64, Vec<usize>)> {
    let chars: Vec<(usize, char)> = text[from..]
        .char_indices()
        .map(|(i, c)| (from + i, c))
        .collect();
    let mut positions = Vec::with_capacity(q.len());
    let mut score = 0i64;
    let mut ci = 0;
    let mut prev: Option<usize> = None;
    for &qc in q {
        // Prefer a word-start occurrence if one comes before the next plain one
        // would break contiguity; otherwise take the first occurrence.
        let mut found = None;
        let contiguous = prev.map(|p| p + 1);
        if let Some(c) = contiguous.filter(|&c| c < chars.len())
            && chars[c].1.to_lowercase().eq(std::iter::once(qc))
        {
            found = Some(c);
        }
        if found.is_none() {
            let first =
                (ci..chars.len()).find(|&j| chars[j].1.to_lowercase().eq(std::iter::once(qc)))?;
            let word = (first..chars.len()).find(|&j| {
                chars[j].1.to_lowercase().eq(std::iter::once(qc)) && is_word_start(text, chars[j].0)
            });
            found = Some(word.unwrap_or(first));
        }
        let j = found?;
        score += 1;
        if Some(j) == contiguous {
            score += 10;
        } else if is_word_start(text, chars[j].0) {
            score += 6;
        }
        positions.push(chars[j].0);
        prev = Some(j);
        ci = j + 1;
    }
    Some((score, positions))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_in_order() {
        assert!(score("mrs", "src/main.rs").is_some());
        assert!(score("srm", "src/main.rs").is_some());
        assert!(score("xyz", "src/main.rs").is_none());
        let (_, pos) = score("main", "src/main.rs").unwrap();
        assert_eq!(pos, vec![4, 5, 6, 7]);
    }

    #[test]
    fn file_name_beats_directory() {
        let a = score("main", "app/main.py").unwrap().0;
        let b = score("main", "main/views/user.py").unwrap().0;
        assert!(a > b);
    }

    #[test]
    fn word_starts_and_contiguity_rank_higher() {
        let exact = score("dock", "Dockerfile").unwrap().0;
        let scattered = score("dock", "d_o_c_k.txt").unwrap().0;
        assert!(exact > scattered);
        let camel = score("gf", "getFoo.ts").unwrap().0;
        let plain = score("gf", "giraffe.ts").unwrap().0;
        assert!(camel > plain);
    }
}
