use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use http::HeaderMap;
use jsonschema::Validator;
use regex::Regex;
use serde_json::{Map, Value, json};

pub struct Contract {
    document: Value,
    routes: Vec<Route>,
    operations: BTreeMap<(String, String), CompiledOperation>,
}

struct Route {
    template: String,
    regex: Regex,
    param_names: Vec<String>,
}

struct CompiledOperation {
    parameters: Vec<CompiledParam>,
    request_body: Option<Validator>,
    responses: BTreeMap<u16, Option<Validator>>,
}

struct CompiledParam {
    name: String,
    location: ParamLocation,
    required: bool,
    validator: Validator,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParamLocation {
    Path,
    Query,
    Header,
}

impl ParamLocation {
    fn as_str(self) -> &'static str {
        match self {
            ParamLocation::Path => "path",
            ParamLocation::Query => "query",
            ParamLocation::Header => "header",
        }
    }
}

#[derive(Debug)]
pub struct RoutedRequest {
    pub template: String,
    pub params: BTreeMap<String, String>,
    pub body: Option<Value>,
}

impl Contract {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let document: Value = serde_json::from_slice(&bytes)
            .with_context(|| format!("parsing {}", path.display()))?;
        let components = document
            .get("components")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        let paths = document
            .get("paths")
            .and_then(Value::as_object)
            .context("OpenAPI document missing paths object")?;

        let param_re = Regex::new(r"\{(\w+)\}").expect("valid param regex");
        let mut routes = Vec::with_capacity(paths.len());
        let mut operations = BTreeMap::new();

        for (template, path_item) in paths {
            let mut pattern = String::from("^");
            let mut param_names = Vec::new();
            let mut cursor = 0;
            for cap in param_re.captures_iter(template) {
                let m = cap.get(0).expect("full match");
                pattern.push_str(&regex::escape(&template[cursor..m.start()]));
                let name = cap[1].to_owned();
                pattern.push_str(&format!("(?P<{name}>[^/]+)"));
                param_names.push(name);
                cursor = m.end();
            }
            pattern.push_str(&regex::escape(&template[cursor..]));
            pattern.push('$');
            let regex = Regex::new(&pattern)
                .with_context(|| format!("compiling route regex for {template}"))?;
            routes.push(Route {
                template: template.clone(),
                regex,
                param_names,
            });

            let ops_obj = path_item
                .as_object()
                .with_context(|| format!("path item {template} must be an object"))?;
            for (method, operation) in ops_obj {
                let method_lower = method.to_ascii_lowercase();
                if !matches!(
                    method_lower.as_str(),
                    "get" | "post" | "put" | "patch" | "delete"
                ) {
                    continue;
                }
                let compiled = compile_operation(&components, &method_lower, template, operation)?;
                operations.insert((method_lower, template.clone()), compiled);
            }
        }

        Ok(Self {
            document,
            routes,
            operations,
        })
    }

    pub fn example(&self, name: &str) -> Result<Value> {
        self.document
            .pointer(&format!("/components/schemas/{name}/examples/0"))
            .cloned()
            .ok_or_else(|| anyhow!("OpenAPI schema {name} missing examples[0]"))
    }

    pub fn route(
        &self,
        method: &str,
        path_and_query: &str,
        headers: &HeaderMap,
        raw: &[u8],
    ) -> Result<RoutedRequest> {
        let (pathname, search) = match path_and_query.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (path_and_query, None),
        };
        let (template, mut params) = self.match_path(pathname)?;
        let operation = self.operation(method, &template)?;
        let mut query = parse_query(search)?;

        for parameter in &operation.parameters {
            let values: Vec<String> = match parameter.location {
                ParamLocation::Path => params.get(&parameter.name).cloned().into_iter().collect(),
                ParamLocation::Query => query.remove(&parameter.name).unwrap_or_default(),
                ParamLocation::Header => headers
                    .get_all(&parameter.name)
                    .iter()
                    .map(|v| {
                        v.to_str()
                            .map(str::to_owned)
                            .map_err(|_| anyhow!("non-UTF-8 header {}", parameter.name))
                    })
                    .collect::<Result<Vec<_>>>()?,
            };

            if values.is_empty() && !parameter.required {
                continue;
            }
            if values.len() != 1 {
                bail!(
                    "Expected one {} parameter {}",
                    parameter.location.as_str(),
                    parameter.name
                );
            }
            parameter
                .validator
                .validate(&Value::String(values[0].clone()))
                .map_err(|err| {
                    anyhow!(
                        "validating {} parameter {}: {err}",
                        parameter.location.as_str(),
                        parameter.name
                    )
                })?;
            if parameter.location == ParamLocation::Query {
                params.insert(parameter.name.clone(), values[0].clone());
            }
        }

        if !query.is_empty() {
            let extra: Vec<&str> = query.keys().map(String::as_str).collect();
            bail!("Unexpected query parameters {extra:?}");
        }

        let body = if let Some(validator) = &operation.request_body {
            let content_type = headers
                .get(http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let media_type = content_type
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if media_type != "application/json" {
                bail!("Expected application/json");
            }
            let parsed: Value = serde_json::from_slice(raw).context("parsing JSON request body")?;
            validator
                .validate(&parsed)
                .map_err(|err| anyhow!("validating request body for {method} {template}: {err}"))?;
            Some(parsed)
        } else if !raw.is_empty() {
            bail!("Unexpected body for {method} {template}");
        } else {
            None
        };

        Ok(RoutedRequest {
            template,
            params,
            body,
        })
    }

    pub fn validate_reply(
        &self,
        method: &str,
        template: &str,
        status: u16,
        body: Option<&Value>,
    ) -> Result<()> {
        let operation = self.operation(method, template)?;
        let expected = operation
            .responses
            .get(&status)
            .ok_or_else(|| anyhow!("Unexpected status {status} for {method} {template}"))?;

        match (expected, body) {
            (Some(validator), Some(value)) => validator
                .validate(value)
                .map_err(|err| anyhow!("validating {status} reply for {method} {template}: {err}")),
            (Some(_), None) => bail!("Expected JSON body for status {status}"),
            (None, Some(_)) => bail!("Unexpected body for status {status}"),
            (None, None) => Ok(()),
        }
    }

    fn match_path(&self, pathname: &str) -> Result<(String, BTreeMap<String, String>)> {
        for route in &self.routes {
            if let Some(caps) = route.regex.captures(pathname) {
                let mut params = BTreeMap::new();
                for name in &route.param_names {
                    let raw = &caps[name.as_str()];
                    let decoded = percent_decode(raw)
                        .with_context(|| format!("decoding path parameter {name}"))?;
                    params.insert(name.clone(), decoded);
                }
                return Ok((route.template.clone(), params));
            }
        }
        bail!("Unknown path {pathname}")
    }

    fn operation(&self, method: &str, template: &str) -> Result<&CompiledOperation> {
        let key = (method.to_ascii_lowercase(), template.to_owned());
        self.operations
            .get(&key)
            .ok_or_else(|| anyhow!("Unknown operation {method} {template}"))
    }
}

fn compile_operation(
    components: &Value,
    method: &str,
    template: &str,
    operation: &Value,
) -> Result<CompiledOperation> {
    let mut parameters = Vec::new();
    if let Some(list) = operation.get("parameters").and_then(Value::as_array) {
        for parameter in list {
            let name = parameter
                .get("name")
                .and_then(Value::as_str)
                .context("parameter missing name")?
                .to_owned();
            let location = match parameter
                .get("in")
                .and_then(Value::as_str)
                .context("parameter missing in")?
            {
                "path" => ParamLocation::Path,
                "query" => ParamLocation::Query,
                "header" => ParamLocation::Header,
                other => bail!("unsupported parameter location {other}"),
            };
            let required = parameter
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let schema = parameter
                .get("schema")
                .context("parameter missing schema")?;
            let validator = build_validator(components, schema)
                .with_context(|| format!("compiling parameter {name} for {method} {template}"))?;
            parameters.push(CompiledParam {
                name,
                location,
                required,
                validator,
            });
        }
    }

    let request_body = if let Some(req_body) = operation.get("requestBody") {
        let schema = req_body
            .pointer("/content/application~1json/schema")
            .context("requestBody missing application/json schema")?;
        Some(
            build_validator(components, schema)
                .with_context(|| format!("compiling request body for {method} {template}"))?,
        )
    } else {
        None
    };

    let responses_obj = operation
        .get("responses")
        .and_then(Value::as_object)
        .with_context(|| format!("operation {method} {template} missing responses"))?;
    let mut responses = BTreeMap::new();
    for (status_str, response) in responses_obj {
        let Ok(status) = status_str.parse::<u16>() else {
            continue;
        };
        let validator =
            if let Some(content) = response.get("content") {
                let schema = content
                .pointer("/application~1json/schema")
                .with_context(|| {
                    format!(
                        "response {status} for {method} {template} missing application/json schema"
                    )
                })?;
                Some(build_validator(components, schema).with_context(|| {
                    format!("compiling {status} response for {method} {template}")
                })?)
            } else {
                None
            };
        responses.insert(status, validator);
    }

    Ok(CompiledOperation {
        parameters,
        request_body,
        responses,
    })
}

fn build_validator(components: &Value, schema: &Value) -> Result<Validator> {
    let root = json!({
        "components": components,
        "allOf": [schema],
    });
    jsonschema::draft202012::options()
        .should_validate_formats(true)
        .build(&root)
        .map_err(|err| anyhow!("building JSON schema validator: {err}"))
}

fn parse_query(search: Option<&str>) -> Result<BTreeMap<String, Vec<String>>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(search) = search else {
        return Ok(out);
    };
    if search.is_empty() {
        return Ok(out);
    }
    for pair in search.split('&') {
        let (raw_k, raw_v) = pair
            .split_once('=')
            .ok_or_else(|| anyhow!("malformed query segment {pair:?}"))?;
        let k = percent_decode_query(raw_k)?;
        let v = percent_decode_query(raw_v)?;
        out.entry(k).or_default().push(v);
    }
    Ok(out)
}

fn percent_decode_query(input: &str) -> Result<String> {
    percent_decode(&input.replace('+', " "))
}

fn percent_decode(input: &str) -> Result<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                bail!("truncated percent escape in {input:?}");
            }
            let hi = from_hex(bytes[i + 1])?;
            let lo = from_hex(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).context("percent-decoded value is not valid UTF-8")
}

fn from_hex(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => bail!("invalid hex digit {}", b as char),
    }
}
