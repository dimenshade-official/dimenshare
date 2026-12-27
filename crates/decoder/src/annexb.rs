//! Splits an H.264 file into pictures. Mirroring delivers them one by one, so only
//! tests and `dimenshare --play` need this.

/// Splits a raw H.264 stream (Annex B) into pictures. Each comes with whether
/// decoding can start there.
pub fn pictures(stream: &[u8]) -> Vec<(&[u8], bool)> {
    let mut pictures = Vec::new();
    let mut start = None;
    // What the picture being collected has so far.
    let (mut has_slice, mut keyframe) = (false, false);
    for (at, unit) in units(stream) {
        let kind = unit.first().map_or(0, |header| header & 0x1F);
        let is_slice = matches!(kind, 1..=5);
        // The first slice of a picture starts at macroblock 0, which is coded as a
        // single 1 bit. Kinds 6 to 9 come before a picture's slices.
        let begins =
            matches!(kind, 6..=9) || (is_slice && unit.get(1).is_some_and(|b| b & 0x80 != 0));
        if begins && has_slice {
            pictures.push((&stream[start.unwrap_or(0)..at], keyframe));
            (start, has_slice, keyframe) = (Some(at), false, false);
        }
        start.get_or_insert(at);
        has_slice |= is_slice;
        keyframe |= kind == 5;
    }
    if has_slice {
        pictures.push((&stream[start.unwrap_or(0)..], keyframe));
    }
    pictures
}

/// The NAL units, each with the position of its start code.
fn units(stream: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let codes: Vec<usize> = stream
        .windows(3)
        .enumerate()
        .filter(|(_, bytes)| *bytes == [0, 0, 1])
        .map(|(at, _)| at)
        .collect();
    let ends: Vec<usize> = codes
        .iter()
        .skip(1)
        .copied()
        .chain([stream.len()])
        .collect();
    codes.into_iter().zip(ends).map(|(at, end)| {
        // A start code may have a fourth byte, a leading zero.
        let four = at > 0 && stream[at - 1] == 0;
        (at - usize::from(four), &stream[at + 3..end])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_units_into_pictures() {
        let stream = [
            &[0, 0, 0, 1, 0x67, 1][..], // SPS
            &[0, 0, 0, 1, 0x68, 1],     // PPS
            &[0, 0, 1, 0x65, 0x88],     // keyframe, first slice
            &[0, 0, 1, 0x65, 0x40],     // keyframe, second slice
            &[0, 0, 0, 1, 0x41, 0x9A],  // next picture
            &[0, 0, 0, 1, 0x41, 0x9B],  // and another
        ];
        let whole = stream.concat();
        assert_eq!(
            pictures(&whole),
            [
                (&stream[..4].concat()[..], true),
                (stream[4], false),
                (stream[5], false)
            ]
        );
    }

    #[test]
    fn survives_garbage() {
        assert!(pictures(&[]).is_empty());
        assert!(pictures(&[0, 0, 1]).is_empty());
        assert!(pictures(b"not a video").is_empty());
    }
}
