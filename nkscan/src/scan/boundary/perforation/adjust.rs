//! Fit the detected boundaries to 144 resampled lines per frame.

/// Resampled lines in one frame
const FRAME: i64 = 144;
/// A gap wider than this is a missing frame
const GAP: i64 = 96;

/// A frame's first and last line
type Span = (i64, i64);

fn gap_before(frames: &[Span], index: usize) -> bool {
    (frames[index].0 - frames[index - 1].1).abs() > GAP
}

/// Each pass reads the original spans so a new estimate cannot move the next gap.
fn insert(out: &mut [Span], from: &[Span], index: usize, frame: Span) {
    out[index + 1..].copy_from_slice(&from[index..from.len() - 1]);
    out[index] = frame;
}

/// Allow three lines of clear film after the preceding frame.
fn after(previous: Span) -> Span {
    let start = previous.1 + 3;
    (start, start + FRAME)
}

/// Return the usable frames, or `None` if the first starts beyond the last valid line.
pub(crate) fn adjust(frames: &[Span], valid: i64) -> Option<Vec<Span>> {
    let n = frames.len();
    let mut bounded = frames.to_vec();

    // No frame is longer than 144 or goes past `valid`
    for i in 0..n {
        if (bounded[i].1 - bounded[i].0) as u32 > FRAME as u32 {
            bounded[i].1 = bounded[i].0 + FRAME;
        }
        if valid < bounded[i].0 {
            bounded[i] = *bounded.get(i.checked_sub(1)?)?;
        } else if valid < bounded[i].1 {
            bounded[i].1 = valid;
            // Keep a partial last frame clear of its predecessor.
            if i > 0 && ((valid - FRAME) as u32) < (bounded[i - 1].1 as u32) {
                bounded[i].0 = bounded[i - 1].1 + 1;
            }
        }
    }

    // A frame into each wide gap
    let mut filled = bounded.clone();
    for i in (1..n.saturating_sub(1)).filter(|&i| gap_before(&bounded, i)) {
        insert(&mut filled, &bounded, i, after(bounded[i - 1]));
    }
    if n >= 2 && gap_before(&bounded, n - 1) {
        filled[n - 1] = after(bounded[n - 2]);
    }

    // Estimate missing leading frames before the final pass over interior gaps.
    let (leading, mut out) = match filled.first() {
        Some(&(s, _)) if s > GAP => {
            // Keep one known frame if the estimated count exceeds capacity.
            let leading = match (s / GAP) as usize {
                leading if leading > n => n - 1,
                leading => leading,
            };
            let lead = (0..leading as i64).map(|j| (j * FRAME, (j + 1) * FRAME));
            (
                leading,
                lead.chain(filled[..n - leading].iter().copied()).collect(),
            )
        }
        _ => (1, filled.clone()),
    };
    for index in (leading..n.saturating_sub(1)).filter(|&index| gap_before(&filled, index)) {
        insert(
            &mut out,
            &filled,
            index,
            (filled[index].0 - FRAME, filled[index].0),
        );
    }

    // A zero end marks the first unused slot.
    Some(out.into_iter().take_while(|&(_, e)| e != 0).collect())
}
