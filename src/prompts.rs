//! MCP prompts: ready-made task descriptions for the model.
//!
//! Every prompt tells the model to take every number from a Jouleon tool or resource and never
//! to calculate, estimate or interpolate values itself (rule "the AI never calculates"). The
//! prompts contain no numbers of their own except the user's arguments.

use rmcp::model::{
    ContentBlock, GetPromptResult, JsonObject, Prompt, PromptArgument, PromptMessage, Role,
};
use rmcp::ErrorData;
use serde_json::{json, Value};

use crate::resources::{self, ProjectSources};

/// Sentence that every prompt ends with.
pub const NO_CALCULATION_RULE: &str = "Rule: take every number (losses, temperatures, \
efficiencies, thermal resistances, component data) from a Jouleon tool result or resource. \
Never calculate, estimate, interpolate, extrapolate or recall a value yourself; if a value is \
not available from a tool, say so instead of guessing. Keep the SI units of the tool results \
(V, A, W, Hz, K/W, s) and temperatures in °C.";

/// Topologies of `compare_parts` and the tool that evaluates each.
pub const TOPOLOGY_TOOLS: [(&str, &str); 3] = [
    ("buck", "buck_losses"),
    ("half_bridge", "half_bridge_losses"),
    ("b6", "b6_losses"),
];

fn arg(name: &str, description: &str) -> PromptArgument {
    PromptArgument::new(name)
        .with_description(description)
        .with_required(true)
}

const PROJECT_ARG: &str = "Project name: a .jouleon file in the server's project directory \
(resource jouleon://project/{name}, see resources/list), without extension; current is the \
project open in the Jouleon desktop app when the app hosts the server";

/// The prompt list (`prompts/list`).
pub fn list() -> Vec<Prompt> {
    vec![
        Prompt::new(
            "loss_balance",
            Some(
                "Loss balance of a Jouleon project: per-device conduction, switching and \
                 reverse-recovery losses in W, junction temperatures in °C, total loss and \
                 efficiency, all from evaluate_project",
            ),
            Some(vec![arg("project", PROJECT_ARG)]),
        )
        .with_title("Loss balance"),
        Prompt::new(
            "size_heatsink",
            Some(
                "Find the largest heat-sink thermal resistance in K/W that keeps every \
                 junction temperature of a project at or below t_j_max_c, by repeated \
                 evaluate_project calls",
            ),
            Some(vec![
                arg("project", PROJECT_ARG),
                arg(
                    "t_j_max_c",
                    "Maximum allowed junction temperature in °C, e.g. 125",
                ),
            ]),
        )
        .with_title("Size heat sink"),
        Prompt::new(
            "compare_parts",
            Some(
                "Compare library parts in one topology at the same operating point: losses in \
                 W and junction temperatures in °C from the topology's loss tool",
            ),
            Some(vec![
                arg(
                    "topology",
                    "Topology: buck (tool buck_losses), half_bridge (half_bridge_losses) or b6 \
                     (b6_losses)",
                ),
                arg(
                    "parts",
                    "Comma-separated library ids, at least two, e.g. \
                     example-si-100v,example-gan-650v (see list_components)",
                ),
            ]),
        )
        .with_title("Compare parts"),
        Prompt::new(
            "new_circuit",
            Some(
                "Design a new circuit from a description, simulate it and turn it into a Jouleon \
                 schematic file (transient_simulate, schematic_create, schematic_simulate)",
            ),
            Some(vec![arg(
                "description",
                "What the circuit should do, with its operating point, e.g. SEPIC converter from \
                 24 V to 12 V, 2 A, 200 kHz",
            )]),
        )
        .with_title("New circuit"),
    ]
}

/// Reads a required string argument (numbers are accepted and turned into text).
fn get(args: &JsonObject, name: &str) -> Result<String, ErrorData> {
    let v = match args.get(name) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    if v.is_empty() {
        return Err(ErrorData::invalid_params(
            format!("missing argument: {name}"),
            None,
        ));
    }
    Ok(v)
}

/// The project argument: a checked name, and the file content when the server can read it.
///
/// With a project directory (or `current` with the app's open project) the project must exist
/// there; the file goes into the prompt as an embedded resource. Without one the prompt asks
/// the model to get the file from the user.
fn project(args: &JsonObject, src: ProjectSources<'_>) -> Result<ProjectArg, ErrorData> {
    let name = resources::project_name(&get(args, "project")?)?;
    let content = src.read(&name)?;
    Ok(ProjectArg { name, content })
}

struct ProjectArg {
    name: String,
    content: Option<String>,
}

impl ProjectArg {
    /// Where the model finds the project, as an instruction.
    fn source(&self) -> String {
        let uri = resources::project_uri(&self.name, false);
        let result = resources::project_uri(&self.name, true);
        match self.content {
            Some(_) => format!(
                "The project {name} is attached below (resource {uri}). Its evaluation is the \
                 resource {result}, or call the tool evaluate_project with the project JSON.",
                name = self.name
            ),
            None => format!(
                "The server has no project directory, so ask the user for the content of \
                 {name}.jouleon (JSON) and pass it to the Jouleon tools as the project argument.",
                name = self.name
            ),
        }
    }

    /// The embedded project file, if available.
    fn attachment(&self) -> Option<PromptMessage> {
        let text = self.content.as_ref()?;
        let uri = resources::project_uri(&self.name, false);
        Some(PromptMessage::new(
            Role::User,
            ContentBlock::resource(
                rmcp::model::ResourceContents::text(text.clone(), uri)
                    .with_mime_type("application/json"),
            ),
        ))
    }
}

fn result(description: &str, text: String, attachment: Option<PromptMessage>) -> GetPromptResult {
    let mut messages = vec![PromptMessage::new_text(Role::User, text)];
    messages.extend(attachment);
    GetPromptResult::new(messages).with_description(description)
}

fn loss_balance(args: &JsonObject, src: ProjectSources<'_>) -> Result<GetPromptResult, ErrorData> {
    let p = project(args, src)?;
    let text = format!(
        "Make a loss balance of the Jouleon project {name}.\n\n{source}\n\n\
         Steps:\n\
         1. Check the project with the tool validate_project.\n\
         2. Evaluate it with the tool evaluate_project (or read the result resource).\n\
         3. Present one table row per device in the order of the result: part, conduction_w, \
         switching_w, reverse_recovery_w (W) and t_j_c (°C). Then total_loss_w (W), efficiency \
         and t_sink_c (°C) exactly as returned; write \"n/a\" where the result is null.\n\
         4. Name the device with the largest loss and the device with the highest t_j_c, as \
         read from the table. Do not add sums, shares or percentages that the tool did not \
         return.\n\n{rule}",
        name = p.name,
        source = p.source(),
        rule = NO_CALCULATION_RULE,
    );
    Ok(result(
        "Loss balance of a Jouleon project",
        text,
        p.attachment(),
    ))
}

fn size_heatsink(args: &JsonObject, src: ProjectSources<'_>) -> Result<GetPromptResult, ErrorData> {
    let p = project(args, src)?;
    let t_raw = get(args, "t_j_max_c")?;
    let t_j_max: f64 = t_raw
        .parse()
        .ok()
        .filter(|t: &f64| t.is_finite())
        .ok_or_else(|| {
            ErrorData::invalid_params(
                format!("t_j_max_c must be a finite number in °C, got {t_raw:?}"),
                None,
            )
        })?;
    let text = format!(
        "Size the heat sink of the Jouleon project {name} so that every junction temperature \
         t_j_c stays at or below {t_j_max} °C.\n\n{source}\n\n\
         The quantity to size is the heat-sink thermal resistance in K/W: thermal.r_sink_ambient \
         for a shared_heatsink thermal setup, or r_case_ambient of every device (all set to the \
         same value) for a per_device setup.\n\n\
         Steps:\n\
         1. Evaluate the project unchanged with evaluate_project and report the highest t_j_c.\n\
         2. Search the largest thermal resistance that keeps the highest t_j_c at or below \
         {t_j_max} °C: change only that value in a copy of the project and call \
         evaluate_project for every trial value. Narrow an interval between a passing and a \
         failing trial value (bisection) until the two differ by less than 2 %.\n\
         3. Report the largest trial value that evaluate_project confirmed as passing, with the \
         t_j_c of every device and total_loss_w for that value, and the smallest failing value \
         you tried. If even a very small value (e.g. 0.001 K/W) fails, say that no heat sink \
         reaches the limit and report that result.\n\
         Do not interpolate between trial results or predict temperatures from earlier \
         evaluations; only evaluated values count.\n\n{rule}",
        name = p.name,
        source = p.source(),
        rule = NO_CALCULATION_RULE,
    );
    Ok(result(
        "Heat-sink sizing for a maximum junction temperature",
        text,
        p.attachment(),
    ))
}

fn compare_parts(args: &JsonObject) -> Result<GetPromptResult, ErrorData> {
    let topology = get(args, "topology")?;
    let tool = TOPOLOGY_TOOLS
        .iter()
        .find(|(t, _)| *t == topology)
        .map(|(_, tool)| *tool)
        .ok_or_else(|| {
            let known: Vec<&str> = TOPOLOGY_TOOLS.iter().map(|(t, _)| *t).collect();
            ErrorData::invalid_params(
                format!(
                    "unknown topology {topology:?}; expected one of {}",
                    known.join(", ")
                ),
                None,
            )
        })?;
    let parts: Vec<String> = get(args, "parts")?
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 2 {
        return Err(ErrorData::invalid_params(
            "parts must name at least two library ids, separated by commas",
            None,
        ));
    }
    // Unknown ids fail here, through the same tool the model will use.
    for id in &parts {
        jouleon_ai::tools::call("get_component", &json!({ "id": id }))
            .map_err(|e| ErrorData::invalid_params(e, None))?;
    }
    let list = parts.join(", ");
    let uris: Vec<String> = parts
        .iter()
        .map(|id| resources::component_uri(id))
        .collect();
    let text = format!(
        "Compare the parts {list} in a {topology} at the same operating point.\n\n\
         Steps:\n\
         1. Get each part's data with the tool get_component (or the resources {uris}).\n\
         2. Ask the user for the operating point and thermal values that the tool {tool} needs \
         (see its input schema; SI units) unless they are already given. Use the same values \
         for every part.\n\
         3. Call {tool} once per part, changing only the part id.\n\
         4. Present one table row per part with the losses (W) and junction temperatures (°C) \
         exactly as {tool} returned them, and rank the parts by the total loss the tool \
         returned. Mention relevant component data (e.g. voltage rating, R_ds,on or V_ce) only \
         as returned by get_component.\n\n{rule}",
        uris = uris.join(", "),
        rule = NO_CALCULATION_RULE,
    );
    Ok(result(
        "Comparison of library parts in one topology",
        text,
        None,
    ))
}

fn new_circuit(args: &JsonObject) -> Result<GetPromptResult, ErrorData> {
    let description = get(args, "description")?;
    let text = format!(
        "Design a new circuit in Jouleon and simulate it: {description}\n\n\
         Steps:\n\
         1. Choose the topology. If the operating point (voltages, load, switching frequency) is \
         not complete, ask the user. Component values that the user did not give are a design \
         choice of yours: list them and say so. The tool converter_filter_design gives the \
         inductor and the output capacitor of the topologies it knows.\n\
         2. Write the circuit as the circuit object of the tool transient_simulate and simulate \
         it. Start the capacitors and inductors near the expected operating point (v0, i0), run \
         until the waveforms repeat and sample whole switching periods at the end of the run \
         (sample_grid) for the values you report. Keep the result small: no max_points unless \
         you need a waveform, max_events 0.\n\
         3. Compare the simulated values with what the user asked for. If they do not fit, change \
         the circuit and simulate again.\n\
         4. Create the schematic with the tool schematic_create from the same circuit, with a \
         title and probes on the nodes that matter, and check it once with schematic_simulate.\n\
         5. Give the user the returned schematic object unchanged as the file <name>.jsch.json \
         (write the file if you can, otherwise show the JSON). The Jouleon app opens it in the \
         schematic editor.\n\
         6. Report the component values, the simulated values with units and the limits: switches \
         and diodes are piecewise linear here, so switching losses are not included. For those \
         use switching_edge, double_pulse_test or the loss tool of the topology. For the \
         conducted emission (EMC) use conducted_emission, for a filter emc_filter_design, for \
         an estimate of the radiated emission radiated_emission, for harmonics, power factor and \
         the harmonic limits of the mains signal_analysis.\n\n{rule}",
        rule = NO_CALCULATION_RULE,
    );
    Ok(result("New circuit, simulated and drawn", text, None))
}

/// Builds the prompt `name` with `args` (`prompts/get`).
///
/// An unknown prompt or a missing or invalid argument is `invalid_params` (-32602).
pub fn get_prompt(
    name: &str,
    args: &JsonObject,
    src: ProjectSources<'_>,
) -> Result<GetPromptResult, ErrorData> {
    match name {
        "loss_balance" => loss_balance(args, src),
        "size_heatsink" => size_heatsink(args, src),
        "compare_parts" => compare_parts(args),
        "new_circuit" => new_circuit(args),
        _ => Err(ErrorData::invalid_params(
            format!("unknown prompt: {name}"),
            None,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: Value) -> JsonObject {
        v.as_object().unwrap().clone()
    }

    fn text(r: &GetPromptResult) -> String {
        match &r.messages[0].content {
            ContentBlock::Text(t) => t.text.clone(),
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[test]
    fn every_listed_prompt_can_be_built() {
        let args = obj(json!({
            "project": "buck", "t_j_max_c": "125",
            "topology": "buck", "parts": "example-si-100v, example-si-100v",
            "description": "SEPIC converter from 24 V to 12 V, 2 A, 200 kHz"
        }));
        for p in list() {
            let r = get_prompt(&p.name, &args, ProjectSources::default()).unwrap();
            assert!(text(&r).contains(NO_CALCULATION_RULE), "{}", p.name);
        }
    }

    #[test]
    fn topologies_name_existing_tools() {
        let names: Vec<&str> = jouleon_ai::tools::specs().iter().map(|s| s.name).collect();
        for (_, tool) in TOPOLOGY_TOOLS {
            assert!(names.contains(&tool), "{tool}");
        }
    }

    #[test]
    fn new_circuit_names_the_description_and_existing_tools() {
        let args = obj(json!({ "description": "SEPIC converter from 24 V to 12 V" }));
        let r = get_prompt("new_circuit", &args, ProjectSources::default()).unwrap();
        let text = text(&r);
        assert!(text.contains("SEPIC converter from 24 V to 12 V"));
        let names: Vec<&str> = jouleon_ai::tools::specs().iter().map(|s| s.name).collect();
        for tool in [
            "converter_filter_design",
            "transient_simulate",
            "schematic_create",
            "schematic_simulate",
            "switching_edge",
            "double_pulse_test",
            "conducted_emission",
            "emc_filter_design",
            "radiated_emission",
            "signal_analysis",
        ] {
            assert!(text.contains(tool) && names.contains(&tool), "{tool}");
        }
    }

    #[test]
    fn invalid_arguments_are_rejected() {
        let bad = [
            ("loss_balance", json!({})),
            ("loss_balance", json!({ "project": "../x" })),
            (
                "size_heatsink",
                json!({ "project": "a", "t_j_max_c": "hot" }),
            ),
            (
                "compare_parts",
                json!({ "topology": "flyback", "parts": "a,b" }),
            ),
            (
                "compare_parts",
                json!({ "topology": "buck", "parts": "example-si-100v" }),
            ),
            (
                "compare_parts",
                json!({ "topology": "buck", "parts": "example-si-100v,nope" }),
            ),
            ("new_circuit", json!({ "description": " " })),
            ("nope", json!({})),
        ];
        for (name, args) in bad {
            let e = get_prompt(name, &obj(args.clone()), ProjectSources::default()).unwrap_err();
            assert_eq!(
                e.code,
                rmcp::model::ErrorCode::INVALID_PARAMS,
                "{name} {args}"
            );
        }
    }

    #[test]
    fn numeric_t_j_max_is_accepted() {
        let r = get_prompt(
            "size_heatsink",
            &obj(json!({ "project": "a", "t_j_max_c": 150 })),
            ProjectSources::default(),
        )
        .unwrap();
        assert!(text(&r).contains("150 °C"));
    }
}
