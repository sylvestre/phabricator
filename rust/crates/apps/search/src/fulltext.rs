//! The Ferret engine's fulltext constraint
//! (`PhabricatorCursorPagedPolicyAwareQuery::withFerretConstraint()` and
//! its `buildFerret*Clause()` methods): the tables a query joins, the
//! conditions on their corpora and the relevance of each document.
//!
//! PHP joins the document, ngram and field tables to the object's table and
//! groups the rows by object. Rust builds the same joins and conditions on
//! the document table alone: [`Sql::phid_condition()`] keeps the objects
//! whose PHID has a matching document, which selects the rows PHP's join
//! and `GROUP BY` select, and [`ranked()`] reads each document's relevance
//! (`_ft_rank`) and `epochModified`, for the `relevance` order. The values
//! are bound rather than quoted into the statement.

use std::collections::HashSet;
use std::fmt::Write;

use phab_conduit::MethodError;
use phab_db::{Database, DbError, sqlx};
use sqlx::Row;

use crate::compiler::{self, Operator, SyntaxError, Token};
use crate::ferret::{Engine, field};
use crate::text::{self, Unsupported};

/// `PhabricatorFerretEngine::getDefaultFunctionKey()`.
const DEFAULT_FUNCTION: &str = "all";

/// MySQL joins at most 61 tables: PHP keeps 16 ngrams at random.
const MAXIMUM_NGRAMS: usize = 16;

/// Why a constraint can't be built.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The query doesn't compile: PHP shows the message.
    #[error(transparent)]
    Syntax(#[from] SyntaxError),
    /// Text Rust can't treat as PHP does.
    #[error("{}", .0.0)]
    Unsupported(Unsupported),
    /// The database failed.
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<Unsupported> for Error {
    fn from(error: Unsupported) -> Self {
        Self::Unsupported(error)
    }
}

impl From<compiler::Error> for Error {
    fn from(error: compiler::Error) -> Self {
        match error {
            compiler::Error::Syntax(syntax) => Self::Syntax(syntax),
            compiler::Error::Unsupported(unsupported) => Self::Unsupported(unsupported),
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

/// `FerretSearchFunction::newFerretSearchFunctions()`: the functions of
/// `PhabricatorFerretFulltextEngineExtension`, by name, and their field.
const FUNCTIONS: &[(&str, &str)] = &[
    ("all", field::ALL),
    ("body", field::BODY),
    ("comment", field::COMMENT),
    ("core", field::CORE),
    ("title", field::TITLE),
];

/// `PhabricatorFerretEngine::getFunctionForName()`: the field key of a
/// function, as typed.
pub fn function_field(raw_name: &str) -> Result<&'static str, SyntaxError> {
    // Function names are latin letters and hyphens, which
    // `phutil_utf8_strtolower()` lowers as ASCII.
    let normalized = raw_name.to_ascii_lowercase();
    FUNCTIONS
        .iter()
        .find(|(name, _)| *name == normalized)
        .map(|(_, key)| *key)
        .ok_or_else(|| {
            let names: Vec<&str> = FUNCTIONS.iter().map(|(name, _)| *name).collect();
            SyntaxError(format!(
                "Unknown search function \"{raw_name}\". Supported functions are: {}. (To \
                 search for a term containing a colon, surround the term in double quotes.)",
                names.join(", ")
            ))
        })
}

/// A field table of the constraint (`$this->ferretTables`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct FieldTable {
    /// The function as typed (the map's key), `rank` for the title join.
    function: String,
    alias: String,
    key: &'static str,
    /// `LEFT JOIN` rather than `JOIN`.
    optional: bool,
}

/// A query's fulltext constraint: its tokens and field tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Constraint {
    tokens: Vec<Token>,
    tables: Vec<FieldTable>,
}

impl Constraint {
    /// `PhabricatorFerretSearchEngineExtension::applyConstraintsToQuery()`
    /// then `withFerretConstraint()`: `None` for a query without tokens,
    /// which adds no constraint.
    pub fn compile(raw_query: &str) -> Result<Option<Self>, Error> {
        let tokens = compiler::new_tokens(raw_query, true)?;
        Self::from_tokens(tokens)
    }

    /// `withFerretConstraint()` of compiled tokens.
    pub fn from_tokens(tokens: Vec<Token>) -> Result<Option<Self>, Error> {
        if tokens.is_empty() {
            return Ok(None);
        }
        let mut tables: Vec<FieldTable> = Vec::new();
        for token in &tokens {
            let function = token.function.as_deref().unwrap_or(DEFAULT_FUNCTION);
            let key = function_field(function)?;
            if !tables.iter().any(|table| table.function == function) {
                tables.push(FieldTable {
                    function: function.to_owned(),
                    alias: format!("ftfield_{}", tables.len() + 1),
                    key,
                    optional: token.operator == Operator::Absent,
                });
            }
        }
        // The title, joined apart to rank the documents; not every document
        // has one.
        tables.push(FieldTable {
            function: "rank".to_owned(),
            alias: "ft_rank".to_owned(),
            key: field::TITLE,
            optional: true,
        });
        Ok(Some(Self { tokens, tables }))
    }

    /// The tokens, for the page's "Searched For".
    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    fn alias(&self, function: &str) -> &str {
        self.tables
            .iter()
            .find(|table| table.function == function)
            .map_or("", |table| table.alias.as_str())
    }
}

/// The document constraints of the fulltext search engine's saved query
/// (`$this->ferretQuery`): authors, owners and status.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentFilter {
    /// `authorPHIDs`.
    pub authors: Vec<String>,
    /// `ownerPHIDs`, without the functions.
    pub owners: Vec<String>,
    /// `withUnowned`: `none()` among the owners.
    pub with_unowned: bool,
    /// `withAnyOwner`: `anyone()` among the owners.
    pub with_any_owner: bool,
    /// `statuses`: `Some(true)` for closed documents only, `Some(false)`
    /// for open ones.
    pub is_closed: Option<bool>,
}

/// `%~`: a `LIKE` pattern matching `value` anywhere.
fn like(value: &str) -> String {
    let mut pattern = String::with_capacity(value.len() + 2);
    pattern.push('%');
    for character in value.chars() {
        if matches!(character, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    pattern
}

/// The statement parts of a constraint on one engine's tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sql {
    /// `<document table> ft_doc` and its joins.
    from: String,
    from_binds: Vec<String>,
    /// The `WHERE` conditions, each parenthesized.
    conditions: Vec<String>,
    condition_binds: Vec<String>,
    /// The relevance (`_ft_rank`) expression.
    rank: String,
    rank_binds: Vec<String>,
}

impl Sql {
    fn where_clause(&self) -> String {
        if self.conditions.is_empty() {
            String::new()
        } else {
            let conditions: Vec<String> = self
                .conditions
                .iter()
                .map(|condition| format!("({condition})"))
                .collect();
            format!(" WHERE {}", conditions.join(" AND "))
        }
    }

    /// `<phid column> IN (SELECT ft_doc.objectPHID ...)`: the objects with
    /// a matching document, and the values to bind, in order.
    pub fn phid_condition(&self, phid_column: &str) -> (String, Vec<String>) {
        let sql = format!(
            "{phid_column} IN (SELECT ft_doc.objectPHID FROM {}{})",
            self.from,
            self.where_clause()
        );
        let binds = self
            .from_binds
            .iter()
            .chain(&self.condition_binds)
            .cloned()
            .collect();
        (sql, binds)
    }
}

/// `trim($text, ' ')`.
fn trim_spaces(text: &str) -> &str {
    text.trim_matches(' ')
}

/// The ngrams of the tokens the ngram table can narrow
/// (`buildFerretJoinClause()`), before the common ones are removed.
fn token_ngrams(tokens: &[Token]) -> Result<Vec<String>, Unsupported> {
    let mut flat = Vec::new();
    for token in tokens {
        if matches!(
            token.operator,
            Operator::Not | Operator::Absent | Operator::Present
        ) {
            continue;
        }
        let value = token.value_str();
        let is_substring = token.operator == Operator::Substring;
        // A substring shorter than an ngram can't use the index.
        if is_substring && value.chars().count() < 3 {
            continue;
        }
        let ngrams = if is_substring {
            text::substring_ngrams(value)?
        } else {
            let terms = text::terms_corpus(value)?;
            let mut ngrams = text::term_ngrams(&terms)?;
            if !token.quoted {
                // Only the ngrams of both the term and its stem.
                let stem = text::stem_token(trim_spaces(&terms))?;
                let stem_ngrams: HashSet<String> = text::term_ngrams(&stem)?.into_iter().collect();
                ngrams.retain(|ngram| stem_ngrams.contains(ngram));
            }
            ngrams
        };
        flat.extend(ngrams);
    }
    Ok(flat)
}

/// The common ngrams among `ngrams`, as MySQL returns them (`CHAR`
/// columns lose their trailing spaces).
async fn common_ngrams(
    database: &Database,
    engine: Engine,
    ngrams: &[String],
) -> Result<HashSet<String>, Error> {
    if ngrams.is_empty() {
        return Ok(HashSet::new());
    }
    let sql = format!(
        "SELECT ngram FROM {} WHERE ngram IN ({})",
        engine.table(database, "fngrams_common"),
        phab_db::placeholders(ngrams.len())
    );
    let rows = phab_db::bind_all(sqlx::query(&sql), ngrams.iter().map(String::as_str))
        .fetch_all(database.pool())
        .await?;
    rows.iter()
        .map(|row| Ok(phab_db::rows::text(row, "ngram")?))
        .collect()
}

/// The parts of the statement of `constraint` and `filter` on the tables
/// of `engine`; `None` when PHP's query can match nothing
/// (`PhabricatorEmptyQueryException`).
pub async fn build(
    database: &Database,
    engine: Engine,
    constraint: Option<&Constraint>,
    filter: Option<&DocumentFilter>,
) -> Result<Option<Sql>, Error> {
    let mut sql = Sql {
        from: format!("{} ft_doc", engine.table(database, "fdocument")),
        from_binds: Vec::new(),
        conditions: Vec::new(),
        condition_binds: Vec::new(),
        rank: "0".to_owned(),
        rank_binds: Vec::new(),
    };
    if let Some(constraint) = constraint {
        add_joins(database, engine, constraint, &mut sql).await?;
        add_conditions(constraint, &mut sql)?;
        add_rank(constraint, &mut sql)?;
    }
    if let Some(filter) = filter
        && !add_filter(filter, &mut sql)
    {
        return Ok(None);
    }
    Ok(Some(sql))
}

/// The condition the `query` constraint of an object type's search adds
/// (`PhabricatorFerretSearchEngineExtension::applyConstraintsToQuery()`)
/// when the results aren't ordered by relevance: `phid_column` must be the
/// PHID of an object with a matching document. `None` for a query without
/// tokens, which adds no constraint.
pub async fn object_condition(
    database: &Database,
    engine: Engine,
    raw_query: &str,
    phid_column: &str,
) -> Result<Option<(String, Vec<String>)>, Error> {
    let Some(constraint) = Constraint::compile(raw_query)? else {
        return Ok(None);
    };
    let mut sql = Sql {
        from: format!("{} ft_doc", engine.table(database, "fdocument")),
        from_binds: Vec::new(),
        conditions: Vec::new(),
        condition_binds: Vec::new(),
        rank: "0".to_owned(),
        rank_binds: Vec::new(),
    };
    add_joins(database, engine, &constraint, &mut sql).await?;
    add_conditions(&constraint, &mut sql)?;
    Ok(Some(sql.phid_condition(phid_column)))
}

/// [`object_condition()`] for the `query` constraint of a `*.search`
/// method, with its values: a query PHP's compiler rejects, or text Rust
/// can't treat as PHP does, is left to PHP.
pub async fn search_condition(
    database: &Database,
    engine: Engine,
    raw_query: &str,
    phid_column: &str,
) -> Result<Option<(String, Vec<serde_json::Value>)>, MethodError> {
    match object_condition(database, engine, raw_query, phid_column).await {
        Ok(condition) => Ok(condition.map(|(sql, binds)| {
            (
                sql,
                binds.into_iter().map(serde_json::Value::String).collect(),
            )
        })),
        Err(Error::Syntax(_)) => Err(MethodError::Unsupported("a fulltext query PHP rejects")),
        Err(Error::Unsupported(_)) => Err(MethodError::Unsupported(
            "fulltext text Rust can't treat as PHP does",
        )),
        Err(Error::Db(error)) => Err(error.into()),
    }
}

/// `buildFerretJoinClause()`.
async fn add_joins(
    database: &Database,
    engine: Engine,
    constraint: &Constraint,
    sql: &mut Sql,
) -> Result<(), Error> {
    let mut flat = token_ngrams(&constraint.tokens)?;
    let common = common_ngrams(database, engine, &flat).await?;
    flat.retain(|ngram| !common.contains(ngram) && !common.contains(ngram.trim_end_matches(' ')));
    // PHP shuffles a longer list and keeps 16: any 16 of them narrow the
    // documents to a set the conditions below reduce to the same rows.
    flat.truncate(MAXIMUM_NGRAMS);

    let ngram_table = engine.table(database, "fngrams");
    for (index, ngram) in flat.into_iter().enumerate() {
        let alias = format!("ftngram_{}", index + 1);
        let _ = write!(
            sql.from,
            " JOIN {ngram_table} `{alias}` ON `{alias}`.documentID = ft_doc.id AND \
             `{alias}`.ngram = ?"
        );
        sql.from_binds.push(ngram);
    }

    let field_table = engine.table(database, "ffield");
    for table in &constraint.tables {
        let join = if table.optional { "LEFT JOIN" } else { "JOIN" };
        let _ = write!(
            sql.from,
            " {join} {field_table} `{alias}` ON ft_doc.id = `{alias}`.documentID AND \
             `{alias}`.fieldKey = '{key}'",
            alias = table.alias,
            key = table.key,
        );
    }
    Ok(())
}

/// `buildFerretWhereClause()`, the tokens' part.
fn add_conditions(constraint: &Constraint, sql: &mut Sql) -> Result<(), Error> {
    for token in &constraint.tokens {
        let value = token.value_str();
        let function = token.function.as_deref().unwrap_or(DEFAULT_FUNCTION);
        let alias = constraint.alias(function);
        let column = |name: &str| format!("`{alias}`.{name}");
        let is_not = match token.operator {
            // The join of the field already requires it.
            Operator::Present => continue,
            Operator::Absent => {
                sql.conditions
                    .push(format!("({} IS NULL)", column("rawCorpus")));
                continue;
            }
            Operator::Not => true,
            Operator::And | Operator::Substring | Operator::Exact => false,
        };
        let negation = if is_not { "NOT " } else { "" };
        if token.operator == Operator::Exact {
            let comparison = if is_not { "!=" } else { "=" };
            sql.conditions
                .push(format!("({} {comparison} ?)", column("rawCorpus")));
            sql.condition_binds.push(value.to_owned());
            continue;
        }
        if token.operator == Operator::Substring {
            sql.conditions
                .push(format!("({} {negation}LIKE ?)", column("rawCorpus")));
            sql.condition_binds.push(like(value));
            continue;
        }

        // The term and normal corpora, so that "raw" doesn't find
        // "strawberry"; negated terms are never stemmed.
        let is_quoted = token.quoted;
        let is_stemmed = !is_quoted && !is_not;
        let mut terms = vec![format!("({} {negation}LIKE ?)", column("termCorpus"))];
        let mut term_binds = vec![like(&text::terms_corpus(value)?)];
        if is_stemmed {
            let stem = text::terms_corpus(&text::stem_token(value)?)?;
            terms.push(format!("({} LIKE ?)", column("normalCorpus")));
            term_binds.push(like(&stem));
        }
        // `%LA` and `%LO` parenthesize each item.
        let joined = |separator: &str| {
            terms
                .iter()
                .map(|term| format!("({term})"))
                .collect::<Vec<_>>()
                .join(separator)
        };
        if is_not {
            sql.conditions.push(joined(" AND "));
        } else if is_quoted {
            sql.conditions.push(format!(
                "({} LIKE ? AND {})",
                column("rawCorpus"),
                joined(" OR ")
            ));
            sql.condition_binds.push(like(value));
        } else {
            sql.conditions.push(joined(" OR "));
        }
        sql.condition_binds.extend(term_binds);
    }
    Ok(())
}

/// `buildFerretSelectClause()`: the relevance of a document, from its
/// title.
fn add_rank(constraint: &Constraint, sql: &mut Sql) -> Result<(), Error> {
    let mut parts = Vec::new();
    for token in &constraint.tokens {
        match token.operator {
            // Not useful for ranking.
            Operator::Not => continue,
            Operator::Substring => {
                parts.push("IF(`ft_rank`.rawCorpus LIKE ?, 2, 0)".to_owned());
                sql.rank_binds.push(like(token.value_str()));
                continue;
            }
            // PHP passes their null value to the string functions.
            Operator::Absent | Operator::Present => {
                return Err(Unsupported("ranking a query with absent or present fields").into());
            }
            Operator::And | Operator::Exact => {}
        }
        let value = token.value_str();
        parts.push("IF(`ft_rank`.termCorpus LIKE ?, 2, 0)".to_owned());
        sql.rank_binds.push(like(&text::terms_corpus(value)?));
        if !token.quoted {
            parts.push("IF(`ft_rank`.normalCorpus LIKE ?, 1, 0)".to_owned());
            let stem = text::terms_corpus(&text::stem_token(value)?)?;
            sql.rank_binds.push(like(&stem));
        }
    }
    parts.push("0".to_owned());
    sql.rank = parts.join(" + ");
    Ok(())
}

/// `buildFerretWhereClause()`, the saved query's part: whether the query
/// can match anything.
fn add_filter(filter: &DocumentFilter, sql: &mut Sql) -> bool {
    if !filter.authors.is_empty() {
        sql.conditions.push(format!(
            "(ft_doc.authorPHID IN ({}))",
            phab_db::placeholders(filter.authors.len())
        ));
        sql.condition_binds.extend(filter.authors.iter().cloned());
    }
    if filter.with_any_owner && filter.with_unowned {
        return false;
    }
    if !filter.owners.is_empty() && !filter.with_any_owner {
        let list = phab_db::placeholders(filter.owners.len());
        if filter.with_unowned {
            sql.conditions.push(format!(
                "(ft_doc.ownerPHID IN ({list}) OR ft_doc.ownerPHID IS NULL)"
            ));
        } else {
            sql.conditions
                .push(format!("(ft_doc.ownerPHID IN ({list}))"));
        }
        sql.condition_binds.extend(filter.owners.iter().cloned());
    } else if filter.with_unowned {
        sql.conditions.push("(ft_doc.ownerPHID IS NULL)".to_owned());
    }
    if filter.with_any_owner {
        sql.conditions
            .push("(ft_doc.ownerPHID IS NOT NULL)".to_owned());
    }
    if let Some(closed) = filter.is_closed {
        sql.conditions
            .push(format!("(ft_doc.isClosed = {})", i32::from(closed)));
    }
    true
}

/// A document of [`ranked()`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranked {
    /// `objectPHID`.
    pub phid: String,
    /// `_ft_rank`.
    pub rank: i64,
    /// `_ft_epochModified`.
    pub modified: i64,
}

/// The documents `sql` matches, with their relevance and modification
/// date, in no order.
pub async fn ranked(database: &Database, sql: &Sql) -> Result<Vec<Ranked>, Error> {
    ranked_limited(database, sql, None).await
}

/// [`ranked()`], when at most `max` documents match; `None` otherwise
/// (more than a caller ranks in memory).
pub async fn ranked_at_most(
    database: &Database,
    sql: &Sql,
    max: usize,
) -> Result<Option<Vec<Ranked>>, Error> {
    let found = ranked_limited(database, sql, Some(max + 1)).await?;
    Ok((found.len() <= max).then_some(found))
}

async fn ranked_limited(
    database: &Database,
    sql: &Sql,
    limit: Option<usize>,
) -> Result<Vec<Ranked>, Error> {
    let statement = format!(
        "SELECT ft_doc.objectPHID AS phid, CAST(MAX({}) AS SIGNED) AS _ft_rank, \
         ft_doc.epochModified AS _ft_epochModified FROM {}{} GROUP BY ft_doc.id{}",
        sql.rank,
        sql.from,
        sql.where_clause(),
        limit.map_or_else(String::new, |limit| format!(" LIMIT {limit}"))
    );
    let binds = sql
        .rank_binds
        .iter()
        .chain(&sql.from_binds)
        .chain(&sql.condition_binds)
        .map(String::as_str);
    let rows = phab_db::bind_all(sqlx::query(&statement), binds)
        .fetch_all(database.pool())
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Ranked {
                phid: phab_db::rows::text(row, "phid")?,
                rank: row.try_get::<i64, _>("_ft_rank")?,
                modified: phab_db::rows::int(row, "_ft_epochModified")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_like_patterns() {
        assert_eq!(like("a_b%c\\d"), "%a\\_b\\%c\\\\d%");
        assert_eq!(like(""), "%%");
    }

    #[test]
    fn names_functions_like_php() {
        assert_eq!(function_field("TITLE"), Ok(field::TITLE));
        assert_eq!(
            function_field("x").unwrap_err().0,
            "Unknown search function \"x\". Supported functions are: all, body, comment, core, \
             title. (To search for a term containing a colon, surround the term in double \
             quotes.)"
        );
    }

    #[test]
    fn builds_conditions_like_php() {
        let constraint = Constraint::compile("title:crash -foo \"bar baz\"")
            .unwrap()
            .unwrap();
        let mut sql = Sql {
            from: String::new(),
            from_binds: Vec::new(),
            conditions: Vec::new(),
            condition_binds: Vec::new(),
            rank: String::new(),
            rank_binds: Vec::new(),
        };
        add_conditions(&constraint, &mut sql).unwrap();
        add_rank(&constraint, &mut sql).unwrap();
        // PHP's statement, with its values bound.
        assert_eq!(
            sql.conditions,
            [
                "((`ftfield_1`.termCorpus LIKE ?)) OR ((`ftfield_1`.normalCorpus LIKE ?))",
                "((`ftfield_1`.termCorpus NOT LIKE ?))",
                "(`ftfield_1`.rawCorpus LIKE ? AND ((`ftfield_1`.termCorpus LIKE ?)))",
            ]
        );
        assert_eq!(
            sql.condition_binds,
            [
                "% crash %",
                "% crash %",
                "% foo %",
                "%bar baz%",
                "% bar baz %"
            ]
        );
        assert_eq!(
            sql.rank,
            "IF(`ft_rank`.termCorpus LIKE ?, 2, 0) + IF(`ft_rank`.normalCorpus LIKE ?, 1, 0) + \
             IF(`ft_rank`.termCorpus LIKE ?, 2, 0) + 0"
        );
        assert_eq!(constraint.tables.len(), 2);
    }
}
