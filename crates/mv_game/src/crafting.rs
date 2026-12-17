//! Crafting (survival, ADR 018): recipes from `assets/recipes.ron` turn voxels in
//! the inventory into tools (wooden and stone ones, the bucket) or other materials.

use std::path::Path;

use anyhow::Context as _;
use mv_materials::{MaterialId, MaterialRegistry};
use serde::Deserialize;

use crate::inventory::{Inventory, Item, Tier, ToolItem};

#[derive(Debug, Deserialize)]
#[serde(rename = "Recipe", deny_unknown_fields)]
struct RecipeDef {
    output: String,
    #[serde(default = "one")]
    count: u32,
    inputs: Vec<(String, u32)>,
}

fn one() -> u32 {
    1
}

/// What a recipe makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Tool(mv_materials::Tool, Tier),
    Material(MaterialId, u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    /// What the UI shows ("stone pickaxe", "glass ×1024").
    pub name: String,
    pub output: Output,
    pub inputs: Vec<(MaterialId, u32)>,
}

/// Parses recipes from RON text; materials are resolved by name.
pub fn parse(text: &str, registry: &MaterialRegistry) -> anyhow::Result<Vec<Recipe>> {
    let defs: Vec<RecipeDef> = ron::from_str(text).context("parsing recipes")?;
    defs.into_iter()
        .map(|d| {
            let material = |name: &str| {
                registry.id(name).ok_or_else(|| {
                    anyhow::anyhow!("recipe for \"{}\": unknown material \"{name}\"", d.output)
                })
            };
            let inputs = d
                .inputs
                .iter()
                .map(|(name, n)| Ok((material(name)?, *n)))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let (output, name) = match ToolItem::parse(&d.output) {
                Some((kind, tier)) => {
                    let probe = ToolItem {
                        kind,
                        tier,
                        left: 0,
                        max: 0,
                    };
                    (Output::Tool(kind, tier), probe.name())
                }
                None => (
                    Output::Material(material(&d.output)?, d.count),
                    format!("{} ×{}", d.output, d.count),
                ),
            };
            Ok(Recipe {
                name,
                output,
                inputs,
            })
        })
        .collect()
}

/// Loads `recipes.ron` from the assets folder (no recipes if it is missing).
pub fn load(assets: &Path, registry: &MaterialRegistry) -> anyhow::Result<Vec<Recipe>> {
    let path = assets.join("recipes.ron");
    if !path.exists() {
        tracing::warn!("no {}: nothing can be crafted", path.display());
        return Ok(Vec::new());
    }
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text, registry).with_context(|| format!("loading {}", path.display()))
}

/// Whether the inventory holds every input of `recipe`.
pub fn can_craft(inv: &Inventory, recipe: &Recipe) -> bool {
    recipe.inputs.iter().all(|&(m, n)| inv.count(m) >= n)
}

/// Crafts `recipe`: takes the inputs and adds the output. Returns false (and
/// changes nothing) if an input is missing or there is no room for the output.
pub fn craft(inv: &mut Inventory, recipe: &Recipe) -> bool {
    if !can_craft(inv, recipe) {
        return false;
    }
    let mut trial = inv.clone();
    for &(m, n) in &recipe.inputs {
        trial.remove(m, n);
    }
    let fits = match recipe.output {
        Output::Tool(kind, tier) => {
            let tool = trial.new_tool(kind, tier);
            trial.add_item(Item::Tool(tool))
        }
        Output::Material(m, n) => trial.add(m, n) == 0,
    };
    if fits {
        *inv = trial;
    }
    fits
}

#[cfg(test)]
mod tests {
    use super::*;
    use mv_core::config::SurvivalConfig;
    use mv_materials::Tool;

    fn registry() -> MaterialRegistry {
        MaterialRegistry::from_sources([(
            "m.ron",
            r#"[
                Material(name: "air",   state: Gas,    density: 1.2,  color: (0, 0, 0, 0)),
                Material(name: "wood",  state: Solid,  density: 700,  color: (1, 1, 1, 255)),
                Material(name: "stone", state: Solid,  density: 2600, color: (2, 2, 2, 255)),
                Material(name: "sand",  state: Powder, density: 1600, color: (3, 3, 3, 255)),
                Material(name: "glass", state: Solid,  density: 2500, color: (4, 4, 4, 255)),
            ]"#,
        )])
        .unwrap()
    }

    #[test]
    fn the_shipped_recipes_load() {
        let registry = MaterialRegistry::load_dir(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/materials").as_ref(),
        )
        .unwrap();
        let text = include_str!("../../../assets/recipes.ron");
        let recipes = parse(text, &registry).unwrap();
        assert!(
            recipes
                .iter()
                .any(|r| r.output == Output::Tool(Tool::Bucket, Tier::Stone))
        );
    }

    #[test]
    fn crafting_takes_the_inputs_and_gives_the_output() {
        let reg = registry();
        let recipes = parse(
            r#"[
                Recipe(output: "stone_pickaxe", inputs: [("wood", 512), ("stone", 1536)]),
                Recipe(output: "glass", count: 100, inputs: [("sand", 100)]),
            ]"#,
            &reg,
        )
        .unwrap();
        assert_eq!(recipes[0].name, "stone pickaxe");
        let mut inv = Inventory::survival(&reg, &SurvivalConfig::default());
        let (wood, stone, sand, glass) = (
            reg.id("wood").unwrap(),
            reg.id("stone").unwrap(),
            reg.id("sand").unwrap(),
            reg.id("glass").unwrap(),
        );
        inv.add(wood, 600);
        inv.add(stone, 1000);
        assert!(!can_craft(&inv, &recipes[0]), "not enough stone");
        assert!(!craft(&mut inv, &recipes[0]));
        inv.add(stone, 600);
        assert!(craft(&mut inv, &recipes[0]));
        assert_eq!((inv.count(wood), inv.count(stone)), (88, 64));
        assert!(inv.slots.iter().any(|s| matches!(
            s,
            Some(Item::Tool(t)) if t.kind == Tool::Pickaxe && t.tier == Tier::Stone && t.left == t.max
        )));
        inv.add(sand, 100);
        assert!(craft(&mut inv, &recipes[1]));
        assert_eq!((inv.count(sand), inv.count(glass)), (0, 100));
        assert!(parse(r#"[Recipe(output: "gold", inputs: [])]"#, &reg).is_err());
    }
}
