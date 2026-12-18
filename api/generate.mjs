#!/usr/bin/env node
// Generates the HTTP layer from openapi.yaml, the single source of truth for the API:
//   ../src/api/gen.rs         Rust: models, the `Api` trait (one method per operation) and the
//                             axum router that parses requests, checks credentials and calls it
//   openapi.json              the same document as JSON, served at /openapi.json
//   ../ui/src/api/schema.d.ts TypeScript types for the browser client (openapi-typescript)
//
//   node generate.mjs          write the files
//   node generate.mjs --check  fail if any of them is out of date (CI)
//
// Operations marked `x-raw: true` (WebSocket, redirects, files, text) get the whole request and
// return a response themselves; every other one gets typed parameters and body and returns its
// typed success value, or an ApiError.
import { readFileSync, writeFileSync, existsSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import YAML from 'yaml';
import openapiTS, { astToString } from 'openapi-typescript';

const here = dirname(fileURLToPath(import.meta.url));
const specPath = join(here, 'openapi.yaml');
const spec = YAML.parse(readFileSync(specPath, 'utf8'));
const check = process.argv.includes('--check');

// ------------------------------------------------------------------ helpers
const pascal = (s) => s.replace(/(^|[_\-\s/{}]+)([a-zA-Z0-9])/g, (_, __, c) => c.toUpperCase()).replace(/[^A-Za-z0-9]/g, '');
const snake = (s) => s.replace(/([a-z0-9])([A-Z])/g, '$1_$2').replace(/[-\s]/g, '_').toLowerCase();
const RESERVED = new Set(['type', 'ref', 'match', 'move', 'loop', 'fn', 'mod', 'use', 'impl', 'self', 'struct', 'enum', 'where', 'async', 'await', 'dyn', 'box', 'in', 'as', 'crate', 'super', 'trait', 'static', 'const', 'let', 'mut', 'pub', 'return', 'true', 'false', 'if', 'else', 'for', 'while', 'break', 'continue', 'extern', 'unsafe', 'override', 'final', 'macro', 'priv', 'typeof', 'unsized', 'virtual', 'yield', 'try', 'abstract', 'become', 'do']);
const field = (name) => { const s = snake(name); return RESERVED.has(s) ? `r#${s}` : s; };
const doc = (text, indent = '') => (text ? String(text).trim().split('\n').map((l) => `${indent}/// ${l}`.trimEnd()).join('\n') + '\n' : '');
const resolve = (obj) => (obj && obj.$ref ? obj.$ref.split('/').slice(1).reduce((o, k) => o[k], spec) : obj);
const refName = (ref) => ref.split('/').pop();

// --------------------------------------------------------------- rust types
const models = [];        // emitted structs and enums, in order
const emitted = new Set();

/** The Rust type for a schema; `hint` names inline enums and objects. */
function rustType(schema, hint) {
  if (!schema) return 'serde_json::Value';
  if (schema.$ref) { const n = refName(schema.$ref); emitModel(n, resolve(schema)); return isAlias(resolve(schema)) ? aliasType(n, resolve(schema)) : n; }
  const types = Array.isArray(schema.type) ? schema.type : schema.type ? [schema.type] : [];
  const nullable = types.includes('null');
  const t = types.find((x) => x !== 'null');
  let r;
  if (!t) r = 'serde_json::Value';
  else if (t === 'string' && schema.enum) { emitEnum(hint, schema); r = hint; }
  else if (t === 'string') r = schema.format === 'binary' ? 'bytes::Bytes' : 'String';
  else if (t === 'integer') r = 'i64';
  else if (t === 'number') r = 'f64';
  else if (t === 'boolean') r = 'bool';
  else if (t === 'array') r = `Vec<${rustType(schema.items, hint + 'Item')}>`;
  else if (t === 'object') {
    if (!schema.properties) r = 'JsonObject';
    else { emitStruct(hint, schema); r = hint; }
  }
  else throw new Error(`unsupported schema type ${t} for ${hint}`);
  return nullable ? `Option<${r}>` : r;
}
const isAlias = (s) => !(s.type === 'object' && s.properties) && !(s.type === 'string' && s.enum);
function aliasType(name, s) { return rustType({ ...s, $ref: undefined }, name); }

function emitModel(name, schema) {
  if (emitted.has(name)) return;
  if (schema.type === 'object' && schema.properties) emitStruct(name, schema);
  else if (schema.type === 'string' && schema.enum) emitEnum(name, schema);
  else emitted.add(name); // aliases are inlined where used
}
function emitEnum(name, schema) {
  if (emitted.has(name)) return; emitted.add(name);
  const variants = schema.enum.map((v) => `    #[serde(rename = "${v}")]\n    ${pascal(v)},`).join('\n');
  const strs = schema.enum.map((v) => `            ${name}::${pascal(v)} => "${v}",`).join('\n');
  models.push(`${doc(schema.description)}#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ${name} {
${variants}
}

impl ${name} {
    pub fn as_str(&self) -> &'static str {
        match self {
${strs}
        }
    }
}
`);
}
function emitStruct(name, schema) {
  if (emitted.has(name)) return; emitted.add(name);
  const req = new Set(schema.required || []);
  const lines = [];
  for (const [prop, ps0] of Object.entries(schema.properties)) {
    const ps = ps0;
    let ty = rustType(ps, name + pascal(prop));
    const nullable = Array.isArray(ps.type) && ps.type.includes('null');
    const attrs = [];
    if (field(prop).replace(/^r#/, '') !== prop) attrs.push(`rename = "${prop}"`);
    if (!req.has(prop)) {
      if (!ty.startsWith('Option<')) ty = `Option<${ty}>`;
      attrs.push('default', 'skip_serializing_if = "Option::is_none"');
    } else if (nullable) attrs.push('default');
    const d = resolve(ps)?.description || ps.description;
    lines.push(`${doc(d, '    ')}${attrs.length ? `    #[serde(${attrs.join(', ')})]\n` : ''}    pub ${field(prop)}: ${ty},`);
  }
  models.push(`${doc(schema.description)}#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ${name} {
${lines.join('\n')}
}
`);
}

// --------------------------------------------------------------- operations
const ops = [];
for (const [path, item] of Object.entries(spec.paths)) {
  for (const method of ['get', 'post', 'put', 'patch', 'delete']) {
    const op = item[method]; if (!op) continue;
    const id = op.operationId; if (!id) throw new Error(`${method} ${path} has no operationId`);
    const params = [...(item.parameters || []), ...(op.parameters || [])].map(resolve);
    const P = pascal(id);
    const pathParams = params.filter((p) => p.in === 'path');
    const queryParams = params.filter((p) => p.in === 'query');
    const security = (op.security || []).map((s) => Object.keys(s)[0]);
    const raw = !!op['x-raw'];
    // request body
    let body = null;
    if (op.requestBody && !raw) {
      const rb = resolve(op.requestBody);
      const [ctype, media] = Object.entries(rb.content)[0];
      if (ctype === 'application/octet-stream') body = { kind: 'bytes', type: 'bytes::Bytes', required: true };
      else body = { kind: 'json', type: rustType(media.schema, P + 'Body'), required: !!rb.required };
    }
    // success response
    let ok = null, status = 200;
    if (!raw) {
      const [code, resp0] = Object.entries(op.responses).find(([c]) => c.startsWith('2'));
      const resp = resolve(resp0); status = +code;
      const media = resp.content?.['application/json'];
      ok = media ? rustType(media.schema, P + 'Response') : '()';
    }
    ops.push({ id, fn: snake(id), P, method, path, axumPath: path.replace(/\{(\w+)\}/g, ':$1'), op, pathParams, queryParams, security, raw, body, ok, status });
  }
}
for (const [n, s] of Object.entries(spec.components.schemas)) emitModel(n, s);

// params structs
const paramStructs = [];
for (const o of ops) {
  if (!o.pathParams.length && !o.queryParams.length) continue;
  const f = [];
  for (const p of o.pathParams) f.push(`    pub ${field(p.name)}: String,`);
  for (const p of o.queryParams) {
    const t = rustType(p.schema, o.P + pascal(p.name));
    f.push(`${doc(p.description, '    ')}${field(p.name).replace(/^r#/, '') !== p.name ? `    #[serde(rename = "${p.name}")]\n` : ''}    pub ${field(p.name)}: ${p.required ? t : `Option<${t}>`},`);
  }
  paramStructs.push(`/// Path and query parameters of \`${o.id}\`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ${o.P}Params {
${f.join('\n')}
}
`);
}

// trait
const traitMethods = ops.map((o) => {
  const args = ['&self'];
  if (o.security.length) args.push('who: Self::Principal');
  if (o.raw) {
    if (o.pathParams.length || o.queryParams.length) args.push(`params: ${o.P}Params`);
    args.push('request: Request');
    return `${doc(`\`${o.method.toUpperCase()} ${o.path}\`${o.op.summary ? ': ' + o.op.summary : ''}`, '    ')}    fn ${o.fn}(${args.join(', ')}) -> impl Future<Output = Response> + Send;`;
  }
  args.push('req: Req');
  if (o.pathParams.length || o.queryParams.length) args.push(`params: ${o.P}Params`);
  if (o.body) args.push(`body: ${o.body.required ? o.body.type : `Option<${o.body.type}>`}`);
  return `${doc(`\`${o.method.toUpperCase()} ${o.path}\`${o.op.summary ? ': ' + o.op.summary : ''}`, '    ')}    fn ${o.fn}(${args.join(', ')}) -> impl Future<Output = Result<${o.ok}, ApiError>> + Send;`;
});

// handlers
const schemeVariant = { session: 'Scheme::Session', agent: 'Scheme::Agent', admin: 'Scheme::Admin' };
const handlers = ops.map((o) => {
  const lines = [];
  lines.push(`async fn h_${o.fn}<A: Api>(State(api): State<Arc<A>>, request: Request) -> Response {`);
  lines.push('    let (mut parts, body) = request.into_parts();');
  lines.push('    let path_map = match Path::<HashMap<String, String>>::from_request_parts(&mut parts, &()).await { Ok(Path(m)) => m, Err(_) => HashMap::new() };');
  const hasParams = o.pathParams.length || o.queryParams.length;
  // credentials first: a caller who may not use the operation learns nothing about its parameters
  lines.push('    let req = Req { headers: parts.headers.clone(), uri: parts.uri.clone(), path: path_map.clone() };');
  if (o.security.length) {
    lines.push(`    let who = match api.authenticate(&req, &[${o.security.map((s) => schemeVariant[s]).join(', ')}]).await { Ok(w) => w, Err(e) => return e.into_response() };`);
  }
  if (hasParams) {
    if (o.pathParams.length) lines.push(`    let mut params: ${o.P}Params = match Query::<${o.P}Params>::try_from_uri(&parts.uri) { Ok(Query(q)) => q, Err(e) => return ApiError::bad_request(format!("{}", e.body_text())).into_response() };`);
    else lines.push(`    let params: ${o.P}Params = match Query::<${o.P}Params>::try_from_uri(&parts.uri) { Ok(Query(q)) => q, Err(e) => return ApiError::bad_request(format!("{}", e.body_text())).into_response() };`);
    for (const p of o.pathParams) lines.push(`    params.${field(p.name)} = path_map.get("${p.name}").cloned().unwrap_or_default();`);
    for (const p of o.queryParams.filter((q) => q.required && resolve(q.schema).type === 'string')) lines.push(`    if params.${field(p.name)}.is_empty() { return ApiError::bad_request("the query parameter \\"${p.name}\\" is required").into_response(); }`);
  }
  const callArgs = [];
  if (o.security.length) callArgs.push('who');
  if (o.raw) {
    if (hasParams) callArgs.push('params');
    lines.push('    let request = Request::from_parts(parts, body);');
    lines.push('    let _ = req;');
    callArgs.push('request');
    lines.push(`    api.${o.fn}(${callArgs.join(', ')}).await`);
  } else {
    callArgs.push('req');
    if (hasParams) callArgs.push('params');
    if (o.body) {
      lines.push('    let request = Request::from_parts(parts, body);');
      if (o.body.kind === 'bytes') {
        lines.push('    let body = match Bytes::from_request(request, &()).await { Ok(b) => b, Err(e) => return ApiError::bad_request(e.body_text()).into_response() };');
      } else if (o.body.required) {
        lines.push(`    let body: ${o.body.type} = match Json::<${o.body.type}>::from_request(request, &()).await { Ok(Json(b)) => b, Err(e) => return ApiError::bad_request(e.body_text()).into_response() };`);
      } else {
        lines.push(`    let body: Option<${o.body.type}> = match Bytes::from_request(request, &()).await { Ok(b) if b.iter().all(|c| c.is_ascii_whitespace()) => None, Ok(b) => match serde_json::from_slice(&b) { Ok(v) => Some(v), Err(e) => return ApiError::bad_request(format!("the request body is not valid: {e}")).into_response() }, Err(e) => return ApiError::bad_request(e.body_text()).into_response() };`);
      }
      callArgs.push('body');
    } else {
      lines.push('    let _ = body;');
    }
    const status = { 200: 'OK', 201: 'CREATED', 202: 'ACCEPTED', 204: 'NO_CONTENT' }[o.status] || 'OK';
    lines.push(`    match api.${o.fn}(${callArgs.join(', ')}).await {`);
    if (o.ok === '()') lines.push(`        Ok(()) => StatusCode::${status}.into_response(),`);
    else lines.push(`        Ok(v) => (StatusCode::${status}, Json(v)).into_response(),`);
    lines.push('        Err(e) => e.into_response(),');
    lines.push('    }');
  }
  lines.push('}');
  return lines.join('\n');
});

// router
const byPath = new Map();
for (const o of ops) { if (!byPath.has(o.axumPath)) byPath.set(o.axumPath, []); byPath.get(o.axumPath).push(o); }
const routes = [...byPath.entries()].map(([p, list]) => `        .route("${p}", ${list.map((o, i) => `${i ? '.' : ''}${o.method}(h_${o.fn}::<A>)`).join('')})`).join('\n');
const opTable = ops.map((o) => `    Operation { id: "${o.id}", method: "${o.method.toUpperCase()}", path: "${o.path}", schemes: &[${o.security.map((s) => schemeVariant[s]).join(', ')}] },`).join('\n');

const rust = `// @generated by api/generate.mjs from api/openapi.yaml. Do not edit by hand:
// change the spec and run \`node api/generate.mjs\`.
#![allow(clippy::all, unused_mut, unused_variables, unused_imports, dead_code)]

use axum::body::Bytes;
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

/// A JSON object whose keys are not fixed by the spec.
pub type JsonObject = serde_json::Map<String, serde_json::Value>;

/// The OpenAPI document this file was generated from, as JSON.
pub const OPENAPI_JSON: &str = include_str!("../../api/openapi.json");

/// How a caller may prove who they are (the spec's security schemes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// The \`daw_session\` cookie set by signing in.
    Session,
    /// A project's agent token: \`Authorization: Bearer\` or \`?token=\`.
    Agent,
    /// The server's admin token: \`Authorization: Bearer\`.
    Admin,
}

/// What a typed operation sees of the request besides its parameters and body.
#[derive(Debug, Clone)]
pub struct Req {
    pub headers: HeaderMap,
    pub uri: Uri,
    /// The path parameters by name (\`pid\`, \`sid\`…).
    pub path: HashMap<String, String>,
}

/// An error answer: \`{"error": message}\` with a status code.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self { ApiError { status, message: message.into() } }
    pub fn bad_request(m: impl Into<String>) -> Self { Self::new(StatusCode::BAD_REQUEST, m) }
    pub fn unauthorized(m: impl Into<String>) -> Self { Self::new(StatusCode::UNAUTHORIZED, m) }
    pub fn forbidden(m: impl Into<String>) -> Self { Self::new(StatusCode::FORBIDDEN, m) }
    pub fn not_found(m: impl Into<String>) -> Self { Self::new(StatusCode::NOT_FOUND, m) }
    pub fn conflict(m: impl Into<String>) -> Self { Self::new(StatusCode::CONFLICT, m) }
    pub fn internal(m: impl Into<String>) -> Self { Self::new(StatusCode::INTERNAL_SERVER_ERROR, m) }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(serde_json::json!({ "error": self.message }))).into_response()
    }
}

/// One operation of the spec, for documentation and tests.
#[derive(Debug, Clone, Copy)]
pub struct Operation {
    pub id: &'static str,
    pub method: &'static str,
    pub path: &'static str,
    /// Accepted credentials; empty means public.
    pub schemes: &'static [Scheme],
}

/// Every operation in the spec.
pub const OPERATIONS: &[Operation] = &[
${opTable}
];

// ------------------------------------------------------------------- models

${models.join('\n')}
// --------------------------------------------------------------- parameters

${paramStructs.join('\n')}
// ---------------------------------------------------------------------- api

/// The server's behaviour: one method per operation of the spec. The router built by
/// [\`router\`] parses each request, calls [\`Api::authenticate\`] for operations that need
/// credentials, and turns the result into a response.
pub trait Api: Send + Sync + 'static {
    /// Who made the request, as established by [\`Api::authenticate\`].
    type Principal: Send + Clone + 'static;

    /// Check the request's credentials against the schemes the operation accepts (any one will
    /// do), and say who the caller is.
    fn authenticate(&self, req: &Req, schemes: &[Scheme]) -> impl Future<Output = Result<Self::Principal, ApiError>> + Send;

${traitMethods.join('\n\n')}
}

/// Routes for every operation of the spec.
pub fn router<A: Api>(api: Arc<A>) -> Router {
    Router::new()
${routes}
        .with_state(api)
}

// ----------------------------------------------------------------- handlers

${handlers.join('\n\n')}
`;

// --------------------------------------------------------------------- write
const outputs = [];
outputs.push([join(here, '../src/api/gen.rs'), rust.replace(/\n{3,}/g, '\n\n')]);
outputs.push([join(here, 'openapi.json'), JSON.stringify(spec, null, 2) + '\n']);
const ts = astToString(await openapiTS(new URL('file://' + specPath)));
outputs.push([join(here, '../ui/src/api/schema.d.ts'), `// @generated by api/generate.mjs from api/openapi.yaml. Do not edit by hand.\n${ts}`]);

let stale = 0;
for (const [file, content] of outputs) {
  const old = existsSync(file) ? readFileSync(file, 'utf8') : null;
  if (old === content) continue;
  if (check) { console.error(`out of date: ${file}`); stale++; continue; }
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, content);
  console.log(`wrote ${file}`);
}
if (check && stale) { console.error('run `node api/generate.mjs` and commit the result'); process.exit(1); }
if (check) console.log('generated files are up to date');
