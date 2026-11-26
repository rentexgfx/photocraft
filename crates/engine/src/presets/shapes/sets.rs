//! Portable, versioned sets of vector shape presets.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{CommandSpec, Group, Result, Session, ShapePreset, all_groups, always, bad, req_str};

const IMPORT: &str = "shape.presets.importSet";
const EXPORT: &str = "shape.presets.exportSet";
const FORMAT: &str = "photocraft-shapes";
const VERSION: u32 = 1;
pub const MAX_SHAPE_SET_BYTES: usize = 64 << 20;
const MAX_KNOTS_PER_SHAPE: usize = 100_000;

#[derive(Serialize, Deserialize)]
struct ShapeSet {
    format: String,
    version: u32,
    groups: Vec<Group<ShapePreset>>,
}

#[derive(Eq, Hash, PartialEq)]
struct ShapeRef<'a> {
    group: &'a str,
    name: &'a str,
}

pub(super) fn import_spec() -> CommandSpec {
    CommandSpec {
        id: IMPORT,
        label: "Import PhotoCraft Shapes",
        menu: &[],
        shortcut: None,
        params: r#"{"data":str (.pcshapes JSON text)} → {count}; adds the shapes to the library"#,
        enabled: always,
        run: import,
        journal: true,
    }
}

pub(super) fn export_spec() -> CommandSpec {
    CommandSpec {
        id: EXPORT,
        label: "Export Selected Shapes",
        menu: &[],
        shortcut: None,
        params: r#"{"shapes":[{"group":str,"name":str},…]} → {data:str (.pcshapes JSON text),count}"#,
        enabled: always,
        run: export,
        journal: false,
    }
}

fn check(groups: &[Group<ShapePreset>], cmd: &str) -> Result<()> {
    if groups.is_empty() || groups.iter().any(|g| g.name.trim().is_empty() || g.items.is_empty()) {
        return Err(bad(cmd, "the set needs at least one named, nonempty group"));
    }
    for shape in groups.iter().flat_map(|g| &g.items) {
        let mut knots = shape.path.subpaths.iter().flat_map(|sub| &sub.knots);
        if shape.name.trim().is_empty()
            || shape.id.as_ref().is_some_and(String::is_empty)
            || shape.path.is_empty()
            || knots.clone().take(MAX_KNOTS_PER_SHAPE + 1).count() > MAX_KNOTS_PER_SHAPE
            || knots.any(|k| {
                [k.anchor, k.in_ctrl, k.out_ctrl].iter().any(|p| {
                    // Path fitting and rasterisation need coordinates within the document's signed pixel range.
                    !p.x.is_finite() || !p.y.is_finite() || p.x.abs() > f64::from(i32::MAX) || p.y.abs() > f64::from(i32::MAX)
                })
            })
        {
            return Err(bad(cmd, format!("invalid path or name for shape {:?}", shape.name)));
        }
    }
    Ok(())
}

fn import(s: &mut Session, p: &Value) -> Result<Value> {
    let text = req_str(p, "data", IMPORT)?;
    if text.len() > MAX_SHAPE_SET_BYTES {
        return Err(bad(IMPORT, "the shape set exceeds 64 MiB"));
    }
    let set: ShapeSet = serde_json::from_str(text).map_err(|e| bad(IMPORT, format!("invalid shape set: {e}")))?;
    if set.format != FORMAT || set.version != VERSION {
        return Err(bad(IMPORT, "unsupported shape set format or version"));
    }
    check(&set.groups, IMPORT)?;
    let count = set.groups.iter().map(|g| g.items.len()).sum::<usize>();
    let mut groups = set.groups;
    super::resolve_import_names(s, &mut groups);
    s.presets.shapes.extend(groups);
    s.presets_changed();
    Ok(json!({"count": count}))
}

fn export(s: &mut Session, p: &Value) -> Result<Value> {
    let refs = p.get("shapes").and_then(Value::as_array).filter(|v| !v.is_empty()).ok_or_else(|| bad(EXPORT, "select at least one shape"))?;
    let library = all_groups(s);
    let mut lookup: HashMap<_, Option<_>> = HashMap::new();
    for g in &library {
        for shape in &g.items {
            let key = ShapeRef { group: &g.name, name: &shape.name };
            lookup.entry(key).and_modify(|item| *item = None).or_insert(Some(shape));
        }
    }
    let mut seen = HashSet::new();
    let mut group_indices = HashMap::new();
    let mut groups: Vec<Group<ShapePreset>> = Vec::new();
    for value in refs {
        let key = ShapeRef { group: req_str(value, "group", EXPORT)?, name: req_str(value, "name", EXPORT)? };
        let item = lookup
            .get(&key)
            .and_then(|item| *item)
            .ok_or_else(|| bad(EXPORT, format!("shape {:?} in group {:?} is missing or ambiguous", key.name, key.group)))?;
        if !seen.insert((key.group, key.name)) {
            continue;
        }
        let index = *group_indices.entry(key.group).or_insert_with(|| {
            groups.push(Group::new(key.group, Vec::new()));
            groups.len() - 1
        });
        if let Some(group) = groups.get_mut(index) {
            group.items.push(item.clone());
        }
    }
    check(&groups, EXPORT)?;
    let set = ShapeSet { format: FORMAT.into(), version: VERSION, groups };
    let data = serde_json::to_string(&set).map_err(|e| bad(EXPORT, e.to_string()))?;
    if data.len() > MAX_SHAPE_SET_BYTES {
        return Err(bad(EXPORT, "the shape set exceeds 64 MiB"));
    }
    Ok(json!({"data": data, "count": seen.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::shapes::parse;

    #[test]
    fn selected_shapes_keep_geometry_order_and_ids_on_another_session() {
        let mut source = Session::new();
        let mut path = parse("M 0 0 C 25 0 100 75 100 100 L 0 100 Z ! O 24 60 8").unwrap();
        path.fill_rule = photocraft_doc::vector::FillRule::EvenOdd;
        let logo = ShapePreset { name: "Curved logo".into(), path: path.clone(), id: Some("portable-id".into()) };
        source.presets.shapes.push(Group::new("Badges", vec![logo.clone(), ShapePreset { name: "Leave behind".into(), ..logo.clone() }]));
        let second = ShapePreset { name: "Outline".into(), path, id: None };
        source.presets.shapes.push(Group::new("Outlines", vec![second.clone()]));

        let result = source.execute(EXPORT, json!({"shapes": [{"group":"Outlines","name":"Outline"}, {"group":"Badges","name":"Curved logo"}]})).unwrap();
        assert_eq!(result["count"], 2);
        let params = json!({"data": result["data"]});
        let mut destination = Session::new();
        destination.execute(IMPORT, params.clone()).unwrap();
        assert!(destination.presets.shapes.ends_with(&[Group::new("Outlines", vec![second]), Group::new("Badges", vec![logo.clone()])]));
        destination.execute(IMPORT, params).unwrap();
        assert_eq!(destination.presets.shapes.last().unwrap().name, "Badges 1");
        assert_eq!(destination.presets.shapes.last().unwrap().items[0], ShapePreset { name: "Curved logo 2".into(), ..logo });
        let mut reopened = Session::new();
        reopened.load_presets_json(destination.presets.to_json(&destination));
        assert_eq!(reopened.presets.shapes, destination.presets.shapes);
    }

    #[test]
    fn malformed_set_and_missing_export_selection_leave_library_untouched() {
        let mut session = Session::new();
        let before = session.presets.to_json(&session);
        let rev = session.presets.rev;
        let mut data = json!({"format": FORMAT, "version": VERSION, "groups": [{
            "name": "Invalid", "items": [
                {"name":"Good", "path": parse("O 50 50 50").unwrap()},
                {"name":"Bad", "path": {"subpaths":[]}}
            ]
        }]});
        assert!(session.execute(IMPORT, json!({"data": data.to_string()})).is_err());
        data["groups"][0]["items"].as_array_mut().unwrap().pop();
        data["version"] = json!(VERSION + 1);
        assert!(session.execute(IMPORT, json!({"data": data.to_string()})).is_err());
        assert!(session.execute(IMPORT, json!({"data": "{"})).is_err());
        for params in [json!({"shapes": []}), json!({"shapes":[{"group":"Missing","name":"Ring"}]})] {
            assert!(session.execute(EXPORT, params).is_err());
        }
        assert_eq!(session.presets.rev, rev);
        assert_eq!(session.presets.to_json(&session), before);
    }
}
