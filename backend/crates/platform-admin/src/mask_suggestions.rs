//! Deterministic sensitive-column suggestions (interfaces.md §55).
//!
//! Rules are intentionally token-based: `token_count` must not match `token`,
//! and `username` must not match `name`. The output is grouped by column name
//! because masking itself is column-scoped (§25.1).

use std::collections::{BTreeMap, BTreeSet};

use platform_datasource::TableMetadata;
use platform_storage::{ColumnMask, MaskStrategy};

pub(crate) const MAX_SUGGESTIONS: usize = 500;
pub(crate) const MAX_COLUMNS_SCANNED: usize = 20_000;
pub(crate) const MAX_OCCURRENCES_PER_COLUMN: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SuggestionOccurrence {
    pub schema: String,
    pub table: String,
    pub data_type: String,
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MaskSuggestion {
    pub column: String,
    pub occurrences: Vec<SuggestionOccurrence>,
    pub suggested_strategy: MaskStrategy,
    pub current_strategy: Option<MaskStrategy>,
    pub confidence: &'static str,
    pub reason: String,
    pub conflict: bool,
}

#[derive(Debug, Clone)]
struct RuleHit {
    strategy: MaskStrategy,
    high_confidence: bool,
    reason: &'static str,
}

#[derive(Default)]
struct Aggregate {
    occurrences: Vec<SuggestionOccurrence>,
    strategies: BTreeSet<u8>,
    reasons: BTreeSet<&'static str>,
    high_confidence: bool,
}

/// Build suggestions for every matching column, ordered by column name.
/// Returns `(suggestions, truncated)`.
pub(crate) fn build_suggestions(
    tables: &[TableMetadata],
    current_masks: &[ColumnMask],
) -> (Vec<MaskSuggestion>, bool) {
    let current: BTreeMap<String, MaskStrategy> = current_masks
        .iter()
        .map(|mask| (mask.column.to_ascii_lowercase(), mask.strategy))
        .collect();
    let mut aggregated: BTreeMap<String, Aggregate> = BTreeMap::new();
    let mut scanned = 0usize;
    let mut truncated = false;

    'tables: for table in tables {
        for column in &table.columns {
            scanned += 1;
            if scanned > MAX_COLUMNS_SCANNED {
                truncated = true;
                break 'tables;
            }
            let is_primary_key = table
                .primary_key
                .iter()
                .any(|key| key.eq_ignore_ascii_case(&column.name));
            let hits = match_column(&column.name, column.comment.as_deref(), is_primary_key);
            if hits.is_empty() {
                continue;
            }
            let entry = aggregated
                .entry(column.name.to_ascii_lowercase())
                .or_default();
            if entry.occurrences.len() < MAX_OCCURRENCES_PER_COLUMN {
                entry.occurrences.push(SuggestionOccurrence {
                    schema: table.schema.clone(),
                    table: table.table.clone(),
                    data_type: column.data_type.clone(),
                    comment: column.comment.clone(),
                });
            }
            for hit in hits {
                entry.strategies.insert(strategy_rank(hit.strategy));
                entry.reasons.insert(hit.reason);
                entry.high_confidence |= hit.high_confidence;
            }
        }
    }

    let mut suggestions: Vec<MaskSuggestion> = aggregated
        .into_iter()
        .map(|(column, aggregate)| {
            let suggested_strategy = aggregate
                .strategies
                .iter()
                .next_back()
                .copied()
                .and_then(strategy_from_rank)
                .unwrap_or(MaskStrategy::Partial);
            MaskSuggestion {
                current_strategy: current.get(&column).copied(),
                column,
                occurrences: aggregate.occurrences,
                suggested_strategy,
                confidence: if aggregate.high_confidence {
                    "high"
                } else {
                    "medium"
                },
                reason: aggregate.reasons.into_iter().collect::<Vec<_>>().join("; "),
                conflict: aggregate.strategies.len() > 1,
            }
        })
        .collect();

    if suggestions.len() > MAX_SUGGESTIONS {
        suggestions.truncate(MAX_SUGGESTIONS);
        truncated = true;
    }
    (suggestions, truncated)
}

fn match_column(name: &str, comment: Option<&str>, primary_key: bool) -> Vec<RuleHit> {
    let tokens = tokens(name);
    let mut name_hits = Vec::new();
    let mut comment_hits = Vec::new();

    if is_secret(&tokens) {
        name_hits.push(RuleHit {
            strategy: MaskStrategy::Null,
            high_confidence: true,
            reason: "column name looks like a secret",
        });
    }
    if is_identifier(&tokens) {
        name_hits.push(RuleHit {
            strategy: MaskStrategy::Null,
            high_confidence: true,
            reason: "column name looks like an identity or account number",
        });
    }
    if tokens
        .iter()
        .any(|token| matches!(token.as_str(), "email" | "mail"))
    {
        name_hits.push(RuleHit {
            strategy: MaskStrategy::Partial,
            high_confidence: true,
            reason: "column name matches email",
        });
    }
    if tokens
        .iter()
        .any(|token| matches!(token.as_str(), "phone" | "mobile" | "tel"))
    {
        name_hits.push(RuleHit {
            strategy: MaskStrategy::Partial,
            high_confidence: true,
            reason: "column name matches contact information",
        });
    }
    if has_sequence(&tokens, &["full", "name"])
        || has_sequence(&tokens, &["real", "name"])
        || tokens
            .iter()
            .any(|token| matches!(token.as_str(), "address" | "street" | "addr"))
    {
        name_hits.push(RuleHit {
            strategy: MaskStrategy::Partial,
            high_confidence: false,
            reason: "column name looks like personal identity information",
        });
    }
    if tokens
        .iter()
        .any(|token| matches!(token.as_str(), "birthday" | "dob"))
        || has_sequence(&tokens, &["birth", "date"])
        || has_sequence(&tokens, &["date", "of", "birth"])
    {
        name_hits.push(RuleHit {
            strategy: MaskStrategy::Partial,
            high_confidence: false,
            reason: "column name looks like a birth date",
        });
    }

    if let Some(comment) = comment {
        let text = comment.to_lowercase();
        if contains_any(
            &text,
            &[
                "密码", "口令", "密钥", "password", "passwd", "secret", "token",
            ],
        ) {
            comment_hits.push(RuleHit {
                strategy: MaskStrategy::Null,
                high_confidence: true,
                reason: "column comment marks a secret",
            });
        }
        if contains_any(
            &text,
            &[
                "身份证",
                "证件号",
                "护照",
                "银行卡",
                "卡号",
                "id card",
                "passport",
                "bank card",
                "ssn",
            ],
        ) {
            comment_hits.push(RuleHit {
                strategy: MaskStrategy::Null,
                high_confidence: true,
                reason: "column comment marks an identity or account number",
            });
        }
        if contains_any(
            &text,
            &[
                "手机号",
                "电话",
                "联系方式",
                "邮箱",
                "email",
                "phone",
                "mobile",
            ],
        ) {
            comment_hits.push(RuleHit {
                strategy: MaskStrategy::Partial,
                high_confidence: true,
                reason: "column comment marks contact information",
            });
        }
        if contains_any(&text, &["姓名", "地址", "住址", "full name", "address"]) {
            comment_hits.push(RuleHit {
                strategy: MaskStrategy::Partial,
                high_confidence: false,
                reason: "column comment marks personal identity information",
            });
        }
        if contains_any(&text, &["生日", "出生", "birth"]) {
            comment_hits.push(RuleHit {
                strategy: MaskStrategy::Partial,
                high_confidence: false,
                reason: "column comment marks a birth date",
            });
        }
    }

    // A primary key is usually an opaque identifier, not PII. Only an explicit
    // comment may override that default.
    if primary_key && comment_hits.is_empty() {
        return Vec::new();
    }
    name_hits.extend(comment_hits);
    name_hits
}

fn is_secret(tokens: &[String]) -> bool {
    let named_secret = tokens.iter().any(|token| {
        matches!(
            token.as_str(),
            "password" | "passwd" | "pwd" | "secret" | "credential"
        )
    });
    let key_pair = has_sequence(tokens, &["api", "key"])
        || has_sequence(tokens, &["access", "key"])
        || has_sequence(tokens, &["private", "key"]);
    let token = tokens.iter().any(|token| token == "token")
        && !tokens.iter().any(|token| {
            matches!(
                token.as_str(),
                "count" | "status" | "type" | "limit" | "length" | "expiry" | "expires" | "usage"
            )
        });
    named_secret || key_pair || token
}

fn is_identifier(tokens: &[String]) -> bool {
    tokens
        .iter()
        .any(|token| matches!(token.as_str(), "ssn" | "passport" | "cvv"))
        || has_sequence(tokens, &["id", "card"])
        || has_sequence(tokens, &["id", "no"])
        || has_sequence(tokens, &["bank", "card"])
        || has_sequence(tokens, &["card", "no"])
        || has_sequence(tokens, &["account", "no"])
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

fn has_sequence(tokens: &[String], sequence: &[&str]) -> bool {
    if sequence.is_empty() || tokens.len() < sequence.len() {
        return false;
    }
    tokens.windows(sequence.len()).any(|window| {
        window
            .iter()
            .zip(sequence)
            .all(|(actual, expected)| actual == expected)
    })
}

fn tokens(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (index, ch) in chars.iter().enumerate() {
        if !ch.is_alphanumeric() {
            if !current.is_empty() {
                out.push(current.to_ascii_lowercase());
                current.clear();
            }
            continue;
        }
        let previous = index.checked_sub(1).and_then(|i| chars.get(i)).copied();
        if ch.is_uppercase()
            && previous.is_some_and(|previous| previous.is_lowercase())
            && !current.is_empty()
        {
            out.push(current.to_ascii_lowercase());
            current.clear();
        }
        current.push(*ch);
    }
    if !current.is_empty() {
        out.push(current.to_ascii_lowercase());
    }
    out
}

fn strategy_rank(strategy: MaskStrategy) -> u8 {
    match strategy {
        MaskStrategy::Partial => 1,
        MaskStrategy::Full => 2,
        MaskStrategy::Null => 3,
    }
}

fn strategy_from_rank(rank: u8) -> Option<MaskStrategy> {
    match rank {
        1 => Some(MaskStrategy::Partial),
        2 => Some(MaskStrategy::Full),
        3 => Some(MaskStrategy::Null),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_datasource::{MetadataColumn, TableMetadata};

    fn table(name: &str, columns: &[(&str, Option<&str>)], primary_key: &[&str]) -> TableMetadata {
        TableMetadata {
            schema: "main".into(),
            table: name.into(),
            table_type: Some("BASE TABLE".into()),
            engine: None,
            charset: None,
            comment: None,
            estimated_rows: None,
            data_length: None,
            index_length: None,
            columns: columns
                .iter()
                .map(|(name, comment)| MetadataColumn {
                    name: (*name).into(),
                    ordinal: 1,
                    data_type: "text".into(),
                    nullable: true,
                    default: None,
                    comment: comment.map(str::to_string),
                    charset: None,
                    collation: None,
                })
                .collect(),
            primary_key: primary_key.iter().map(|key| (*key).into()).collect(),
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
        }
    }

    fn suggest(tables: &[TableMetadata]) -> Vec<MaskSuggestion> {
        build_suggestions(tables, &[]).0
    }

    #[test]
    fn token_boundaries_avoid_false_positives() {
        let tables = [table(
            "users",
            &[
                ("token_count", None),
                ("username", None),
                ("email", None),
                ("password", None),
                ("api_key", None),
            ],
            &["id"],
        )];
        let suggestions = suggest(&tables);
        let columns: Vec<&str> = suggestions
            .iter()
            .map(|item| item.column.as_str())
            .collect();
        assert_eq!(columns, vec!["api_key", "email", "password"]);
        assert_eq!(suggestions[2].suggested_strategy, MaskStrategy::Null);
    }

    #[test]
    fn primary_key_needs_an_explicit_comment() {
        let tables = [table(
            "users",
            &[("id", None), ("member_id", Some("身份证号"))],
            &["id", "member_id"],
        )];
        let suggestions = suggest(&tables);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].column, "member_id");
        assert_eq!(suggestions[0].suggested_strategy, MaskStrategy::Null);
    }

    #[test]
    fn same_column_is_aggregated_to_the_strongest_strategy() {
        let tables = [
            table("a", &[("code", Some("身份证号"))], &[]),
            table("b", &[("code", Some("邮箱"))], &[]),
        ];
        let suggestions = suggest(&tables);
        assert_eq!(suggestions.len(), 1);
        let suggestion = &suggestions[0];
        assert_eq!(suggestion.column, "code");
        assert_eq!(suggestion.suggested_strategy, MaskStrategy::Null);
        assert!(suggestion.conflict);
        assert_eq!(suggestion.occurrences.len(), 2);
    }

    #[test]
    fn current_strategy_is_reported() {
        let tables = [table("users", &[("email", None)], &[])];
        let current = [ColumnMask {
            column: "email".into(),
            strategy: MaskStrategy::Full,
            updated_at: None,
        }];
        let (suggestions, truncated) = build_suggestions(&tables, &current);
        assert!(!truncated);
        assert_eq!(suggestions[0].current_strategy, Some(MaskStrategy::Full));
        assert_eq!(suggestions[0].suggested_strategy, MaskStrategy::Partial);
    }
}
