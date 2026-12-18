//! Fail-closed GraphQL request parser and root-field safety evaluator for
//! credentialed `POST` routes that declare per-field `graphql` rules.
//!
//! Every request body is parsed before the account's Vault credential is read
//! or any network connection is opened. Aliases, root inline fragments, root
//! named fragment spreads and `operationName` are resolved; unparseable bodies,
//! subscriptions, ambiguous multi-operation documents, fragment cycles and
//! unlisted root fields are all refused without ever falling back to the route
//! ceiling.
use super::{HttpError, Result};
use chariox_app_package::{GraphqlRoute, RouteSafety};
use serde::de::{self, DeserializeSeed, MapAccess, Visitor};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Maximum GraphQL JSON request body buffered for inspection (256 KiB).
pub(super) const MAX_GRAPHQL_BODY_BYTES: usize = 256 * 1024;
const MAX_TOKENS: usize = 16_384;
const MAX_DEPTH: usize = 64;

/// A GraphQL account request must declare a single `application/json`
/// `Content-Type` header (with optional `charset=utf-8` parameter) so the
/// kernel broker and upstream server always agree on body decoding.
pub(super) fn is_json_content_type(headers: &[(String, String)]) -> bool {
    let mut found: Option<&str> = None;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-type") {
            if found.is_some() {
                return false;
            }
            found = Some(value.as_str());
        }
    }
    let Some(raw) = found else {
        return false;
    };
    let mut parts = raw.split(';');
    let Some(media_type) = parts.next().map(str::trim) else {
        return false;
    };
    if !media_type.eq_ignore_ascii_case("application/json") {
        return false;
    }
    for param in parts {
        let param = param.trim();
        let Some((key, val)) = param.split_once('=') else {
            return false;
        };
        let key = key.trim();
        let val = val.trim().trim_matches('"');
        if key.is_empty() || val.is_empty() {
            return false;
        }
        if key.eq_ignore_ascii_case("charset") && !val.eq_ignore_ascii_case("utf-8") {
            return false;
        }
    }
    true
}

/// Evaluates the highest `RouteSafety` required by the root fields of the
/// GraphQL operation that will actually execute.
pub(super) fn required_safety(body: &[u8], route: &GraphqlRoute) -> Result<RouteSafety> {
    if body.is_empty() || body.len() > MAX_GRAPHQL_BODY_BYTES {
        return Err(if body.len() > MAX_GRAPHQL_BODY_BYTES {
            HttpError::Limit
        } else {
            HttpError::Invalid
        });
    }
    let request = parse_request_envelope(body)?;
    let document = parse_document(&request.query)?;
    evaluate_document(&document, request.operation_name.as_deref(), route)
}

struct GraphqlRequest {
    query: String,
    operation_name: Option<String>,
}

/// Strictly parses a top-level GraphQL-over-HTTP JSON object:
/// - Rejects non-objects (e.g. batched arrays)
/// - Rejects duplicate top-level keys (prevents first-vs-last key smuggling)
/// - Rejects unknown keys (including `extensions` / persisted-query hashes)
/// - Requires non-empty string `query`, optional string/null `operationName`,
///   and optional object/null `variables`.
fn parse_request_envelope(body: &[u8]) -> Result<GraphqlRequest> {
    let text = std::str::from_utf8(body).map_err(|_| HttpError::Invalid)?;
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let request = RequestSeed
        .deserialize(&mut deserializer)
        .map_err(|_| HttpError::Invalid)?;
    deserializer.end().map_err(|_| HttpError::Invalid)?;
    if request.query.trim().is_empty() {
        return Err(HttpError::Invalid);
    }
    if let Some(name) = &request.operation_name {
        if !is_graphql_name(name) {
            return Err(HttpError::Invalid);
        }
    }
    Ok(request)
}

struct RequestSeed;
impl<'de> DeserializeSeed<'de> for RequestSeed {
    type Value = GraphqlRequest;
    fn deserialize<D>(self, deserializer: D) -> std::result::Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_map(RequestVisitor)
    }
}

struct RequestVisitor;
impl<'de> Visitor<'de> for RequestVisitor {
    type Value = GraphqlRequest;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a GraphQL JSON request object")
    }

    fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut query: Option<String> = None;
        let mut operation_name: Option<Option<String>> = None;
        let mut saw_variables = false;

        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "query" => {
                    if query.is_some() {
                        return Err(de::Error::duplicate_field("query"));
                    }
                    query = Some(map.next_value::<String>()?);
                }
                "operationName" => {
                    if operation_name.is_some() {
                        return Err(de::Error::duplicate_field("operationName"));
                    }
                    operation_name = Some(map.next_value::<Option<String>>()?);
                }
                "variables" => {
                    if saw_variables {
                        return Err(de::Error::duplicate_field("variables"));
                    }
                    saw_variables = true;
                    let value = map.next_value::<serde_json::Value>()?;
                    if !matches!(
                        value,
                        serde_json::Value::Null | serde_json::Value::Object(_)
                    ) {
                        return Err(de::Error::custom("variables must be an object or null"));
                    }
                }
                _ => {
                    return Err(de::Error::unknown_field(
                        &key,
                        &["query", "operationName", "variables"],
                    ));
                }
            }
        }
        let query = query.ok_or_else(|| de::Error::missing_field("query"))?;
        Ok(GraphqlRequest {
            query,
            operation_name: operation_name.flatten(),
        })
    }
}

fn is_graphql_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Bang,
    Dollar,
    Amp,
    LParen,
    RParen,
    Spread,
    Colon,
    Equals,
    At,
    LBracket,
    RBracket,
    LBrace,
    Pipe,
    RBrace,
    Name(&'a str),
    Number,
    String,
}

fn lex(source: &str) -> Result<Vec<Token<'_>>> {
    let source = source.strip_prefix('\u{FEFF}').unwrap_or(source);
    let bytes = source.as_bytes();
    let mut index = 0usize;
    let mut tokens = Vec::new();

    while index < bytes.len() {
        let b = bytes[index];
        match b {
            b' ' | b'\t' | b'\n' | b'\r' | b',' => {
                index += 1;
            }
            b'#' => {
                index += 1;
                while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
                    if bytes[index] < 0x20 && bytes[index] != b'\t' {
                        return Err(HttpError::Invalid);
                    }
                    index += 1;
                }
            }
            b'!' => {
                push_token(&mut tokens, Token::Bang)?;
                index += 1;
            }
            b'$' => {
                push_token(&mut tokens, Token::Dollar)?;
                index += 1;
            }
            b'&' => {
                push_token(&mut tokens, Token::Amp)?;
                index += 1;
            }
            b'(' => {
                push_token(&mut tokens, Token::LParen)?;
                index += 1;
            }
            b')' => {
                push_token(&mut tokens, Token::RParen)?;
                index += 1;
            }
            b':' => {
                push_token(&mut tokens, Token::Colon)?;
                index += 1;
            }
            b'=' => {
                push_token(&mut tokens, Token::Equals)?;
                index += 1;
            }
            b'@' => {
                push_token(&mut tokens, Token::At)?;
                index += 1;
            }
            b'[' => {
                push_token(&mut tokens, Token::LBracket)?;
                index += 1;
            }
            b']' => {
                push_token(&mut tokens, Token::RBracket)?;
                index += 1;
            }
            b'{' => {
                push_token(&mut tokens, Token::LBrace)?;
                index += 1;
            }
            b'|' => {
                push_token(&mut tokens, Token::Pipe)?;
                index += 1;
            }
            b'}' => {
                push_token(&mut tokens, Token::RBrace)?;
                index += 1;
            }
            b'.' => {
                if bytes.get(index..index + 3) != Some(b"...") {
                    return Err(HttpError::Invalid);
                }
                push_token(&mut tokens, Token::Spread)?;
                index += 3;
            }
            b'"' => {
                index = lex_string(bytes, index)?;
                push_token(&mut tokens, Token::String)?;
            }
            b'-' | b'0'..=b'9' => {
                index = lex_number(bytes, index)?;
                push_token(&mut tokens, Token::Number)?;
            }
            b'_' | b'A'..=b'Z' | b'a'..=b'z' => {
                let start = index;
                index += 1;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                {
                    index += 1;
                }
                push_token(&mut tokens, Token::Name(&source[start..index]))?;
            }
            _ => return Err(HttpError::Invalid),
        }
    }
    Ok(tokens)
}

fn push_token<'a>(tokens: &mut Vec<Token<'a>>, token: Token<'a>) -> Result<()> {
    if tokens.len() >= MAX_TOKENS {
        return Err(HttpError::Limit);
    }
    tokens.push(token);
    Ok(())
}

fn lex_number(bytes: &[u8], mut index: usize) -> Result<usize> {
    if bytes[index] == b'-' {
        index += 1;
    }
    let Some(&first) = bytes.get(index) else {
        return Err(HttpError::Invalid);
    };
    if first == b'0' {
        index += 1;
        if bytes.get(index).is_some_and(u8::is_ascii_digit) {
            return Err(HttpError::Invalid);
        }
    } else if first.is_ascii_digit() {
        index += 1;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
    } else {
        return Err(HttpError::Invalid);
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        if !bytes.get(index).is_some_and(u8::is_ascii_digit) {
            return Err(HttpError::Invalid);
        }
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        if !bytes.get(index).is_some_and(u8::is_ascii_digit) {
            return Err(HttpError::Invalid);
        }
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
    }
    // GraphQL spec: a Number cannot be immediately followed by NameStart or `.`.
    if let Some(&next) = bytes.get(index) {
        if next.is_ascii_alphabetic() || next == b'_' || next == b'.' {
            return Err(HttpError::Invalid);
        }
    }
    Ok(index)
}

fn lex_string(bytes: &[u8], index: usize) -> Result<usize> {
    if bytes.get(index..index + 3) == Some(b"\"\"\"") {
        let mut cursor = index + 3;
        while cursor < bytes.len() {
            if bytes.get(cursor..cursor + 4) == Some(b"\\\"\"\"") {
                cursor += 4;
                continue;
            }
            if bytes.get(cursor..cursor + 3) == Some(b"\"\"\"") {
                return Ok(cursor + 3);
            }
            let b = bytes[cursor];
            if b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r') {
                return Err(HttpError::Invalid);
            }
            cursor += 1;
        }
        return Err(HttpError::Invalid);
    }

    let mut cursor = index + 1;
    while cursor < bytes.len() {
        let b = bytes[cursor];
        match b {
            b'"' => return Ok(cursor + 1),
            b'\n' | b'\r' => return Err(HttpError::Invalid),
            b'\\' => {
                cursor += 1;
                let Some(&esc) = bytes.get(cursor) else {
                    return Err(HttpError::Invalid);
                };
                match esc {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => cursor += 1,
                    b'u' => {
                        cursor += 1;
                        if bytes.get(cursor) == Some(&b'{') {
                            cursor += 1;
                            let start = cursor;
                            while bytes.get(cursor).is_some_and(u8::is_ascii_hexdigit) {
                                cursor += 1;
                            }
                            let len = cursor - start;
                            if len == 0 || len > 6 || bytes.get(cursor) != Some(&b'}') {
                                return Err(HttpError::Invalid);
                            }
                            let hex = std::str::from_utf8(&bytes[start..cursor])
                                .map_err(|_| HttpError::Invalid)?;
                            let code =
                                u32::from_str_radix(hex, 16).map_err(|_| HttpError::Invalid)?;
                            if char::from_u32(code).is_none() {
                                return Err(HttpError::Invalid);
                            }
                            cursor += 1;
                        } else {
                            let Some(digits) = bytes.get(cursor..cursor + 4) else {
                                return Err(HttpError::Invalid);
                            };
                            if !digits.iter().all(u8::is_ascii_hexdigit) {
                                return Err(HttpError::Invalid);
                            }
                            cursor += 4;
                        }
                    }
                    _ => return Err(HttpError::Invalid),
                }
            }
            byte if byte < 0x20 && byte != b'\t' => return Err(HttpError::Invalid),
            _ => cursor += 1,
        }
    }
    Err(HttpError::Invalid)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OperationKind {
    Query,
    Mutation,
    Subscription,
}

struct Document<'a> {
    operations: Vec<Operation<'a>>,
    fragments: BTreeMap<&'a str, Vec<Selection<'a>>>,
}

struct Operation<'a> {
    kind: OperationKind,
    name: Option<&'a str>,
    selections: Vec<Selection<'a>>,
}

enum Selection<'a> {
    Field(&'a str),
    InlineFragment(Vec<Selection<'a>>),
    FragmentSpread(&'a str),
}

fn parse_document(source: &str) -> Result<Document<'_>> {
    let tokens = lex(source)?;
    if tokens.is_empty() {
        return Err(HttpError::Invalid);
    }
    let mut parser = Parser { tokens, pos: 0 };
    parser.parse_document()
}

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<Token<'a>> {
        self.tokens.get(self.pos).copied()
    }

    fn next(&mut self) -> Result<Token<'a>> {
        let token = self.peek().ok_or(HttpError::Invalid)?;
        self.pos += 1;
        Ok(token)
    }

    fn expect(&mut self, wanted: Token<'a>) -> Result<()> {
        if self.next()? == wanted {
            Ok(())
        } else {
            Err(HttpError::Invalid)
        }
    }

    fn expect_name(&mut self) -> Result<&'a str> {
        match self.next()? {
            Token::Name(name) => Ok(name),
            _ => Err(HttpError::Invalid),
        }
    }

    fn parse_document(&mut self) -> Result<Document<'a>> {
        let mut operations = Vec::new();
        let mut fragments = BTreeMap::new();

        while let Some(token) = self.peek() {
            match token {
                Token::LBrace => {
                    let selections = self.parse_selection_set(0)?;
                    operations.push(Operation {
                        kind: OperationKind::Query,
                        name: None,
                        selections,
                    });
                }
                Token::Name("query") => {
                    self.pos += 1;
                    operations.push(self.parse_operation(OperationKind::Query)?);
                }
                Token::Name("mutation") => {
                    self.pos += 1;
                    operations.push(self.parse_operation(OperationKind::Mutation)?);
                }
                Token::Name("subscription") => {
                    self.pos += 1;
                    operations.push(self.parse_operation(OperationKind::Subscription)?);
                }
                Token::Name("fragment") => {
                    self.pos += 1;
                    let name = self.expect_name()?;
                    if name == "on" {
                        return Err(HttpError::Invalid);
                    }
                    if self.expect_name()? != "on" {
                        return Err(HttpError::Invalid);
                    }
                    let _type_condition = self.expect_name()?;
                    self.parse_directives(0)?;
                    let selections = self.parse_selection_set(0)?;
                    if fragments.insert(name, selections).is_some() {
                        return Err(HttpError::Invalid);
                    }
                }
                _ => return Err(HttpError::Invalid),
            }
        }
        Ok(Document {
            operations,
            fragments,
        })
    }

    fn parse_operation(&mut self, kind: OperationKind) -> Result<Operation<'a>> {
        let name = match self.peek() {
            Some(Token::Name(name)) => {
                self.pos += 1;
                Some(name)
            }
            _ => None,
        };
        if self.peek() == Some(Token::LParen) {
            self.parse_variable_definitions()?;
        }
        self.parse_directives(0)?;
        let selections = self.parse_selection_set(0)?;
        Ok(Operation {
            kind,
            name,
            selections,
        })
    }

    fn parse_variable_definitions(&mut self) -> Result<()> {
        self.expect(Token::LParen)?;
        if self.peek() == Some(Token::RParen) {
            return Err(HttpError::Invalid);
        }
        while self.peek() != Some(Token::RParen) {
            self.expect(Token::Dollar)?;
            let _var = self.expect_name()?;
            self.expect(Token::Colon)?;
            self.parse_type(0)?;
            if self.peek() == Some(Token::Equals) {
                self.pos += 1;
                self.parse_value(0, true)?;
            }
            self.parse_directives(0)?;
        }
        self.expect(Token::RParen)
    }

    fn parse_type(&mut self, depth: usize) -> Result<()> {
        if depth >= MAX_DEPTH {
            return Err(HttpError::Limit);
        }
        match self.next()? {
            Token::Name(_) => {}
            Token::LBracket => {
                self.parse_type(depth + 1)?;
                self.expect(Token::RBracket)?;
            }
            _ => return Err(HttpError::Invalid),
        }
        if self.peek() == Some(Token::Bang) {
            self.pos += 1;
        }
        Ok(())
    }

    fn parse_directives(&mut self, depth: usize) -> Result<()> {
        while self.peek() == Some(Token::At) {
            self.pos += 1;
            let _name = self.expect_name()?;
            if self.peek() == Some(Token::LParen) {
                self.parse_arguments(depth)?;
            }
        }
        Ok(())
    }

    fn parse_arguments(&mut self, depth: usize) -> Result<()> {
        if depth >= MAX_DEPTH {
            return Err(HttpError::Limit);
        }
        self.expect(Token::LParen)?;
        if self.peek() == Some(Token::RParen) {
            return Err(HttpError::Invalid);
        }
        while self.peek() != Some(Token::RParen) {
            let _arg = self.expect_name()?;
            self.expect(Token::Colon)?;
            self.parse_value(depth + 1, false)?;
        }
        self.expect(Token::RParen)
    }

    fn parse_value(&mut self, depth: usize, const_only: bool) -> Result<()> {
        if depth >= MAX_DEPTH {
            return Err(HttpError::Limit);
        }
        match self.next()? {
            Token::Dollar => {
                if const_only {
                    return Err(HttpError::Invalid);
                }
                let _var = self.expect_name()?;
                Ok(())
            }
            Token::Number | Token::String | Token::Name(_) => Ok(()),
            Token::LBracket => {
                while self.peek() != Some(Token::RBracket) {
                    self.parse_value(depth + 1, const_only)?;
                }
                self.expect(Token::RBracket)
            }
            Token::LBrace => {
                while self.peek() != Some(Token::RBrace) {
                    let _field = self.expect_name()?;
                    self.expect(Token::Colon)?;
                    self.parse_value(depth + 1, const_only)?;
                }
                self.expect(Token::RBrace)
            }
            _ => Err(HttpError::Invalid),
        }
    }

    fn parse_selection_set(&mut self, depth: usize) -> Result<Vec<Selection<'a>>> {
        if depth >= MAX_DEPTH {
            return Err(HttpError::Limit);
        }
        self.expect(Token::LBrace)?;
        if self.peek() == Some(Token::RBrace) {
            return Err(HttpError::Invalid);
        }
        let mut selections = Vec::new();
        while self.peek() != Some(Token::RBrace) {
            match self.peek() {
                Some(Token::Spread) => {
                    self.pos += 1;
                    match self.peek() {
                        Some(Token::Name("on")) => {
                            self.pos += 1;
                            let _type_condition = self.expect_name()?;
                            self.parse_directives(depth + 1)?;
                            let inner = self.parse_selection_set(depth + 1)?;
                            selections.push(Selection::InlineFragment(inner));
                        }
                        Some(Token::Name(name)) => {
                            self.pos += 1;
                            self.parse_directives(depth + 1)?;
                            selections.push(Selection::FragmentSpread(name));
                        }
                        Some(Token::At | Token::LBrace) => {
                            self.parse_directives(depth + 1)?;
                            let inner = self.parse_selection_set(depth + 1)?;
                            selections.push(Selection::InlineFragment(inner));
                        }
                        _ => return Err(HttpError::Invalid),
                    }
                }
                Some(Token::Name(_)) => {
                    let first = self.expect_name()?;
                    let actual_name = if self.peek() == Some(Token::Colon) {
                        self.pos += 1;
                        self.expect_name()?
                    } else {
                        first
                    };
                    if self.peek() == Some(Token::LParen) {
                        self.parse_arguments(depth + 1)?;
                    }
                    self.parse_directives(depth + 1)?;
                    if self.peek() == Some(Token::LBrace) {
                        let _nested = self.parse_selection_set(depth + 1)?;
                    }
                    selections.push(Selection::Field(actual_name));
                }
                _ => return Err(HttpError::Invalid),
            }
        }
        self.expect(Token::RBrace)?;
        Ok(selections)
    }
}

fn evaluate_document(
    document: &Document<'_>,
    operation_name: Option<&str>,
    route: &GraphqlRoute,
) -> Result<RouteSafety> {
    if document.operations.is_empty() {
        return Err(HttpError::Invalid);
    }
    if document
        .operations
        .iter()
        .any(|op| op.kind == OperationKind::Subscription)
    {
        return Err(HttpError::Invalid);
    }
    let mut seen_names = BTreeSet::new();
    let mut has_anonymous = false;
    for op in &document.operations {
        match op.name {
            Some(name) => {
                if !seen_names.insert(name) {
                    return Err(HttpError::Invalid);
                }
            }
            None => has_anonymous = true,
        }
    }
    // GraphQL Section 5.2.2.1 (Lone Anonymous Operation): an anonymous
    // operation is invalid when the document defines more than one operation.
    if has_anonymous && document.operations.len() > 1 {
        return Err(HttpError::Invalid);
    }

    let selected = match operation_name {
        None => {
            if document.operations.len() != 1 {
                return Err(HttpError::Invalid);
            }
            &document.operations[0]
        }
        Some(wanted) => document
            .operations
            .iter()
            .find(|op| op.name == Some(wanted))
            .ok_or(HttpError::Invalid)?,
    };

    let mut root_fields = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut memo: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    collect_root_fields(
        &selected.selections,
        &document.fragments,
        &mut visiting,
        &mut memo,
        &mut root_fields,
        0,
    )?;
    if root_fields.is_empty() {
        return Err(HttpError::Invalid);
    }

    let allowed = match selected.kind {
        OperationKind::Query => &route.queries,
        OperationKind::Mutation => &route.mutations,
        OperationKind::Subscription => return Err(HttpError::Invalid),
    };
    let mut highest = None;
    for field in root_fields {
        let Some(&safety) = allowed.get(field) else {
            return Err(HttpError::RouteNotDeclared);
        };
        highest = Some(highest.map_or(safety, |current: RouteSafety| current.max(safety)));
    }
    highest.ok_or(HttpError::Invalid)
}

fn collect_root_fields<'a>(
    selections: &[Selection<'a>],
    fragments: &BTreeMap<&'a str, Vec<Selection<'a>>>,
    visiting: &mut BTreeSet<&'a str>,
    memo: &mut BTreeMap<&'a str, BTreeSet<&'a str>>,
    out: &mut BTreeSet<&'a str>,
    depth: usize,
) -> Result<()> {
    if depth >= MAX_DEPTH {
        return Err(HttpError::Limit);
    }
    for selection in selections {
        match selection {
            Selection::Field(name) => {
                out.insert(*name);
            }
            Selection::InlineFragment(inner) => {
                collect_root_fields(inner, fragments, visiting, memo, out, depth + 1)?;
            }
            Selection::FragmentSpread(name) => {
                if let Some(cached) = memo.get(name) {
                    out.extend(cached.iter().copied());
                    continue;
                }
                let Some(fragment) = fragments.get(name) else {
                    return Err(HttpError::Invalid);
                };
                if !visiting.insert(*name) {
                    return Err(HttpError::Invalid);
                }
                let mut resolved = BTreeSet::new();
                collect_root_fields(
                    fragment,
                    fragments,
                    visiting,
                    memo,
                    &mut resolved,
                    depth + 1,
                )?;
                visiting.remove(name);
                out.extend(resolved.iter().copied());
                memo.insert(*name, resolved);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
