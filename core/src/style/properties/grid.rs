//! Parsing of the grid properties.

use cssparser::{match_ignore_ascii_case, ParseError, Parser, Token};

use crate::style::values::{
    GridArea, GridAutoFlow, GridLine, RepeatCount, SpecifiedLengthPercentage,
    SpecifiedTrackBreadth, SpecifiedTrackComponent, SpecifiedTrackList, SpecifiedTrackSize,
};

use super::length::parse_length_percentage;
use super::PropertyDeclaration;

/// `grid-template-columns`/`grid-template-rows`.
/// `none | [ <line-names>? <track-size> | <repeat> ]+ <line-names>?`
pub(super) fn parse_track_list<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedTrackList, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(SpecifiedTrackList::default());
    }

    let mut components = Vec::new();
    // Line names can sit before and after the tracks. Keep `components.len() + 1` entries.
    let mut line_names: Vec<Vec<String>> = vec![parse_line_names(input)];

    loop {
        if let Ok(repeat) = input.try_parse(parse_track_repeat) {
            components.push(repeat);
        } else if let Ok(size) = input.try_parse(parse_track_size) {
            components.push(SpecifiedTrackComponent::Single(size));
        } else {
            break;
        }
        line_names.push(parse_line_names(input));
    }

    if components.is_empty() {
        return Err(input.new_custom_error(()));
    }
    Ok(SpecifiedTrackList {
        components,
        line_names,
    })
}

/// Line names in `[a b]` form. An empty `Vec` when absent (there is always one entry per track boundary).
fn parse_line_names(input: &mut Parser<'_, '_>) -> Vec<String> {
    input
        .try_parse(|input| {
            input.expect_square_bracket_block()?;
            input.parse_nested_block(|input| -> Result<Vec<String>, ParseError<'_, ()>> {
                let mut names = Vec::new();
                while let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) {
                    names.push(ident.as_ref().to_string());
                }
                Ok(names)
            })
        })
        .unwrap_or_default()
}

/// `repeat( [ <integer> | auto-fill | auto-fit ] , <track-list> )`.
fn parse_track_repeat<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedTrackComponent, ParseError<'i, ()>> {
    input.expect_function_matching("repeat")?;
    input.parse_nested_block(|input| {
        let count = if let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) {
            match_ignore_ascii_case! { &ident,
                "auto-fill" => RepeatCount::AutoFill,
                "auto-fit" => RepeatCount::AutoFit,
                _ => return Err(input.new_custom_error(())),
            }
        } else {
            let count = input.expect_integer()?;
            if count < 1 {
                return Err(input.new_custom_error(()));
            }
            RepeatCount::Count(count as u16)
        };
        input.expect_comma()?;

        let mut tracks = Vec::new();
        let mut line_names: Vec<Vec<String>> = vec![parse_line_names(input)];
        while let Ok(size) = input.try_parse(parse_track_size) {
            tracks.push(size);
            line_names.push(parse_line_names(input));
        }
        if tracks.is_empty() {
            return Err(input.new_custom_error(()));
        }
        Ok(SpecifiedTrackComponent::Repeat {
            count,
            tracks,
            line_names,
        })
    })
}

/// `<track-size> = <track-breadth> | minmax(<inflexible>, <track-breadth>) |
/// `fit-content(<length-percentage>)`.
fn parse_track_size<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedTrackSize, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_function_matching("minmax"))
        .is_ok()
    {
        return input.parse_nested_block(|input| {
            let min = parse_track_breadth(input)?;
            // Per the CSS spec, `fr` cannot be the first argument of minmax().
            if matches!(min, SpecifiedTrackBreadth::Fr(_)) {
                return Err(input.new_custom_error(()));
            }
            input.expect_comma()?;
            let max = parse_track_breadth(input)?;
            Ok(SpecifiedTrackSize::MinMax(min, max))
        });
    }
    if input
        .try_parse(|input| input.expect_function_matching("fit-content"))
        .is_ok()
    {
        return input.parse_nested_block(|input| {
            Ok(SpecifiedTrackSize::FitContent(parse_length_percentage(
                input,
            )?))
        });
    }
    Ok(SpecifiedTrackSize::Breadth(parse_track_breadth(input)?))
}

/// `<track-breadth> = <length-percentage> | <flex> | auto | min-content | max-content`.
fn parse_track_breadth<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedTrackBreadth, ParseError<'i, ()>> {
    if let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) {
        return match_ignore_ascii_case! { &ident,
            "auto" => Ok(SpecifiedTrackBreadth::Auto),
            "min-content" => Ok(SpecifiedTrackBreadth::MinContent),
            "max-content" => Ok(SpecifiedTrackBreadth::MaxContent),
            _ => Err(input.new_custom_error(())),
        };
    }
    // `<flex>` (`1fr`). cssparser returns a number with `fr` as a Dimension token.
    if let Ok(fr) = input.try_parse(|input| -> Result<f32, ParseError<'i, ()>> {
        let token = input.next()?.clone();
        match token {
            Token::Dimension {
                value, ref unit, ..
            } if unit.eq_ignore_ascii_case("fr") => {
                if value < 0.0 {
                    return Err(input.new_custom_error(()));
                }
                Ok(value)
            }
            _ => Err(input.new_custom_error(())),
        }
    }) {
        return Ok(SpecifiedTrackBreadth::Fr(fr));
    }

    match parse_length_percentage(input)? {
        SpecifiedLengthPercentage::Length(length) => Ok(SpecifiedTrackBreadth::Length(length)),
        SpecifiedLengthPercentage::Percentage(v) => Ok(SpecifiedTrackBreadth::Percentage(v)),
        // A `calc()` track size is not supported (the type handed to taffy has no compound
        // value; a known simplification).
        SpecifiedLengthPercentage::Calc(_) => Err(input.new_custom_error(())),
    }
}

/// `grid-auto-columns`/`grid-auto-rows`. `<track-size>+`.
pub(super) fn parse_auto_track_list<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<SpecifiedTrackSize>, ParseError<'i, ()>> {
    let mut sizes = Vec::new();
    while let Ok(size) = input.try_parse(parse_track_size) {
        sizes.push(size);
    }
    if sizes.is_empty() {
        return Err(input.new_custom_error(()));
    }
    Ok(sizes)
}

/// `grid-auto-flow: [ row | column ] || dense`.
pub(super) fn parse_grid_auto_flow<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<GridAutoFlow, ParseError<'i, ()>> {
    let mut column = None;
    let mut dense = false;
    loop {
        let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) else {
            break;
        };
        match_ignore_ascii_case! { &ident,
            "row" if column.is_none() => column = Some(false),
            "column" if column.is_none() => column = Some(true),
            "dense" if !dense => dense = true,
            _ => return Err(input.new_custom_error(())),
        }
    }
    if column.is_none() && !dense {
        return Err(input.new_custom_error(()));
    }
    Ok(match (column.unwrap_or(false), dense) {
        (false, false) => GridAutoFlow::Row,
        (false, true) => GridAutoFlow::RowDense,
        (true, false) => GridAutoFlow::Column,
        (true, true) => GridAutoFlow::ColumnDense,
    })
}

/// `grid-row-start` and friends.
/// `auto | <integer> | span <integer> | <custom-ident> | span <custom-ident>`
pub(super) fn parse_grid_line<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<GridLine, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("auto"))
        .is_ok()
    {
        return Ok(GridLine::Auto);
    }
    if input
        .try_parse(|input| input.expect_ident_matching("span"))
        .is_ok()
    {
        // Accepts both `span <integer>` and `span <custom-ident> <integer>?`.
        if let Ok(count) = input.try_parse(|input| input.expect_integer()) {
            if count < 1 {
                return Err(input.new_custom_error(()));
            }
            return Ok(GridLine::Span(count as u16));
        }
        let name = input.expect_ident()?.as_ref().to_string();
        let count = input.try_parse(|input| input.expect_integer()).unwrap_or(1);
        if count < 1 {
            return Err(input.new_custom_error(()));
        }
        return Ok(GridLine::NamedSpan(name, count as u16));
    }
    if let Ok(line) = input.try_parse(|input| input.expect_integer()) {
        // `0` is invalid (per the CSS spec, line numbers start at 1 and negatives count from the end).
        if line == 0 {
            return Err(input.new_custom_error(()));
        }
        return Ok(GridLine::Line(line as i16));
    }
    Ok(GridLine::Named(input.expect_ident()?.as_ref().to_string()))
}

/// `grid-row: <start> [/ <end>]?`. An omitted end is `auto` (as the spec says).
pub(super) fn parse_grid_row_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (start, end) = parse_grid_line_pair(input)?;
    Ok(vec![D::GridRowStart(start), D::GridRowEnd(end)])
}

pub(super) fn parse_grid_column_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (start, end) = parse_grid_line_pair(input)?;
    Ok(vec![D::GridColumnStart(start), D::GridColumnEnd(end)])
}

fn parse_grid_line_pair<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<(GridLine, GridLine), ParseError<'i, ()>> {
    let start = parse_grid_line(input)?;
    let end = if input.try_parse(|input| input.expect_delim('/')).is_ok() {
        parse_grid_line(input)?
    } else {
        // When a single named line is written, as in `grid-row: foo`, the end takes the same
        // name (per the CSS spec). Otherwise it is `auto`.
        match &start {
            GridLine::Named(name) => GridLine::Named(name.clone()),
            _ => GridLine::Auto,
        }
    };
    Ok((start, end))
}

/// `grid-area: <row-start> [/ <col-start> [/ <row-end> [/ <col-end>]]]`.
pub(super) fn parse_grid_area_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let row_start = parse_grid_line(input)?;

    let mut slots = Vec::new();
    while input.try_parse(|input| input.expect_delim('/')).is_ok() {
        slots.push(parse_grid_line(input)?);
    }

    // An omitted slot takes the name of the corresponding start if that is a named line, and
    // `auto` otherwise (per the CSS spec).
    let fallback = |line: &GridLine| match line {
        GridLine::Named(name) => GridLine::Named(name.clone()),
        _ => GridLine::Auto,
    };
    let column_start = slots
        .first()
        .cloned()
        .unwrap_or_else(|| fallback(&row_start));
    let row_end = slots
        .get(1)
        .cloned()
        .unwrap_or_else(|| fallback(&row_start));
    let column_end = slots
        .get(2)
        .cloned()
        .unwrap_or_else(|| fallback(&column_start));

    Ok(vec![
        D::GridRowStart(row_start),
        D::GridColumnStart(column_start),
        D::GridRowEnd(row_end),
        D::GridColumnEnd(column_end),
    ])
}

/// `grid-template-areas: none | <string>+`. Checks that every row has the same number of
/// columns and that cells with the same name form a rectangle, ignoring the whole declaration (`Err`) on a violation.
pub(super) fn parse_grid_template_areas<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<GridArea>, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(Vec::new());
    }

    let mut rows: Vec<Vec<String>> = Vec::new();
    while let Ok(s) = input.try_parse(|input| input.expect_string_cloned()) {
        rows.push(s.split_whitespace().map(|cell| cell.to_string()).collect());
    }
    if rows.is_empty() {
        return Err(input.new_custom_error(()));
    }

    let column_count = rows[0].len();
    if column_count == 0 || rows.iter().any(|row| row.len() != column_count) {
        return Err(input.new_custom_error(()));
    }

    // Collect the extent of each name (its minimum and maximum row and column) and check
    // that the resulting rectangle is filled with no gaps.
    let mut bounds: Vec<(String, usize, usize, usize, usize)> = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            // A `.` (one or more in a row) is an unnamed cell.
            if cell.chars().all(|ch| ch == '.') {
                continue;
            }
            match bounds.iter_mut().find(|(name, ..)| name == cell) {
                Some((_, row_start, row_end, column_start, column_end)) => {
                    *row_start = (*row_start).min(r);
                    *row_end = (*row_end).max(r);
                    *column_start = (*column_start).min(c);
                    *column_end = (*column_end).max(c);
                }
                None => bounds.push((cell.clone(), r, r, c, c)),
            }
        }
    }

    for (name, row_start, row_end, column_start, column_end) in &bounds {
        for row in rows.iter().take(row_end + 1).skip(*row_start) {
            for cell in row.iter().take(column_end + 1).skip(*column_start) {
                if cell != name {
                    // Disjoint or L-shaped (non-rectangular) areas are invalid.
                    return Err(input.new_custom_error(()));
                }
            }
        }
    }

    Ok(bounds
        .into_iter()
        .map(
            |(name, row_start, row_end, column_start, column_end)| GridArea {
                name,
                // taffy's `GridTemplateArea` holds 1-indexed grid line numbers (the area's
                // implicit `-start`/`-end` line names are registered with those numbers).
                // From 0-indexed cell coordinates, the start converts with +1 and the end
                // with +2 (the line after the final cell).
                row_start: row_start as u16 + 1,
                row_end: row_end as u16 + 2,
                column_start: column_start as u16 + 1,
                column_end: column_end as u16 + 2,
            },
        )
        .collect())
}
