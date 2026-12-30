//! Name resolution and query planning: AST in, [`Plan`] out.
//!
//! Binding resolves every identifier against the tables in scope and
//! rewrites the AST into the executor's expression form. Planning then
//! decides, for each `SELECT`, in which order the tables are joined and how
//! each one is reached: by rowid, through an index, through a transient
//! hash table, or by scanning.

use crate::error::{Error, Result};
use crate::func::{lookup_agg, lookup_scalar};
use crate::pager::Pager;
use crate::plan::*;
use crate::schema::{Index, Schema, Table};
use crate::sql::ast::{
    self, BinaryOp, FromItem, JoinKind, LikeOp, ResultColumn, SelectBody, TableSource,
};
use crate::value::{Affinity, Collation, Value};
use std::collections::HashMap;
use std::rc::Rc;

mod single;

struct ScopeCol {
    name: String,
    aff: Affinity,
    coll: Collation,
    /// Hidden from `*` and from unqualified lookups: the right-hand copy of
    /// a column merged by USING or NATURAL.
    hidden: bool,
    /// Left out of `*` and NATURAL joins but nameable: the hidden columns
    /// of a table-valued function.
    nostar: bool,
}

/// Per column of a table, the bound expression of a virtual generated
/// column and the (cursor, column) pairs it reads.
type GenCols = Vec<Option<(Expr, Vec<(usize, usize)>)>>;

struct ScopeSource {
    cursor: usize,
    /// Lower-cased alias or table name; empty for an unnamed subquery.
    name: String,
    cols: Vec<ScopeCol>,
    /// Column index that yields the rowid, for tables that have one.
    rowid: Option<usize>,
    /// For a flattened view or subquery: each column is this expression
    /// over the inner query's (now merged) sources.
    virt: Option<Vec<Expr>>,
    /// For each virtual column, the (cursor, column) pairs it reads; they
    /// are marked as used only when the column itself is used.
    virt_used: Vec<Vec<(usize, usize)>>,
    /// For a table with virtual generated columns: per column, the bound
    /// expression that computes it and the (cursor, column) pairs it reads.
    gen: GenCols,
}

#[derive(Default)]
struct Scope {
    sources: Vec<ScopeSource>,
    /// Result-column aliases, usable in WHERE / GROUP BY / HAVING.
    aliases: Vec<(String, ast::Expr)>,
}

struct CteDef {
    name: String,
    columns: Vec<String>,
    select: Rc<ast::Select>,
    /// How many CTEs and scopes were visible where this one was defined.
    ctes_len: usize,
    scopes_len: usize,
    recursive: bool,
}

/// A recursive CTE whose step is being bound: inside it, the CTE's name
/// means the current row (the work table).
struct WorkDef {
    name: String,
    id: usize,
    cols: Vec<ColInfo>,
    depth: usize,
}

/// Window functions of the SELECT being bound.
#[derive(Default)]
struct WinScope {
    calls: Vec<WindowCall>,
    allowed: bool,
    named: Vec<(String, ast::WindowSpec)>,
}

struct AggFrame {
    slot: usize,
    calls: Vec<AggCall>,
    allowed: bool,
}

enum ItemKind {
    Table(Rc<Table>),
    Sub { query: Box<Query>, correlated: bool },
}

struct Item {
    cursor: usize,
    name: String,
    kind: ItemKind,
    left_join: bool,
    ncols: usize,
    indexed: ast::Indexed,
    /// Cursors of this query's other FROM items that this one reads (the
    /// arguments of a table-valued function); it must run inside them.
    deps: Vec<usize>,
    /// The table's expression and partial indexes, bound over its cursor.
    special: Vec<SpecialIndex>,
}

/// An expression or partial index, with its key expressions and WHERE
/// terms bound over the cursor of the table it indexes, so the planner
/// can match them against the query's own expressions.
#[derive(Clone)]
struct SpecialIndex {
    index: Rc<Index>,
    /// Per key column: the bound expression, or None for a plain column.
    keys: Vec<Option<Expr>>,
    /// The AND terms of a partial index's WHERE.
    terms: Vec<Expr>,
}

/// Constraint column numbers from here up stand for the expression key at
/// that offset of the index being considered.
const EXPR_KEY: usize = usize::MAX / 2;

struct Conj {
    expr: Expr,
    /// For a LEFT JOIN's ON term: the item it belongs to.
    left_on: Option<usize>,
    /// Items of this query that the term reads.
    items: Vec<usize>,
}

/// A WHERE term of the shape `column op value` usable to drive an access.
struct Constraint {
    col: usize,
    op: BinaryOp,
    /// For `op == Eq` the value(s) to look up; for ranges always `One`.
    rhs: KeyExpr,
    aff: Affinity,
    coll: Collation,
}

impl Constraint {
    fn one(&self) -> Option<&Expr> {
        match &self.rhs {
            KeyExpr::One(e) => Some(e),
            _ => None,
        }
    }
}

pub struct Binder<'a> {
    schema: &'a Schema,
    next_sub: usize,
    next_slot: usize,
    /// Log of every cursor referenced, in binding order.
    refs: Vec<usize>,
    used: Vec<Vec<bool>>,
    scopes: Vec<Scope>,
    ctes: Vec<CteDef>,
    aggs: Vec<AggFrame>,
    wins: Vec<WinScope>,
    view_depth: usize,
    /// Set when an error came from the ordinary (materializing) path, so a
    /// flattening attempt above it reports it instead of falling back.
    ordinary_err: bool,
    /// Nesting depth of SELECTs being bound.
    query_depth: usize,
    /// Set when the last name resolved to a flattened view's column (its
    /// name, for naming result columns).
    virt_hit: Option<String>,
    /// INDEXED BY / NOT INDEXED, by cursor.
    indexed: HashMap<usize, ast::Indexed>,
    work_tables: Vec<WorkDef>,
    next_work: usize,
    /// Expression and partial indexes of each table cursor (see
    /// [`SpecialIndex`]), for ORDER BY planning.
    specials: HashMap<usize, Vec<SpecialIndex>>,
    /// The table behind each table cursor.
    cursor_tables: HashMap<usize, Rc<Table>>,
    /// Cursors on the NULL-filled side of an outer join.
    nullable: std::collections::HashSet<usize>,
}

fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn split_and<'e>(e: &'e ast::Expr, out: &mut Vec<&'e ast::Expr>) {
    match e {
        ast::Expr::Binary(BinaryOp::And, a, b) => {
            split_and(a, out);
            split_and(b, out);
        }
        other => out.push(other),
    }
}

fn is_rowid_name(name: &str) -> bool {
    ["rowid", "oid", "_rowid_"]
        .iter()
        .any(|n| name.eq_ignore_ascii_case(n))
}

/// The row a trigger is running for, seen as `NEW` and `OLD`.
#[derive(Clone, Default)]
pub struct TriggerRow {
    pub columns: Vec<String>,
    /// Each column's collation (NEW and OLD keep it, but no affinity).
    pub colls: Vec<Collation>,
    pub new: Option<(i64, Vec<Value>)>,
    pub old: Option<(i64, Vec<Value>)>,
}

thread_local! {
    static TRIGGER_ROWS: std::cell::RefCell<Vec<TriggerRow>> = const { std::cell::RefCell::new(Vec::new()) };
}

thread_local! {
    /// The database unqualified names resolve in while a non-TEMP view's
    /// body is bound or a non-TEMP trigger runs: SQLite fixes them to the
    /// object's own file. None: the usual search (temp, main, attached).
    static FIXED_DB: std::cell::RefCell<Vec<Option<String>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The database unqualified names are fixed to, if any.
pub fn fixed_db() -> Option<String> {
    FIXED_DB.with(|f| f.borrow().last().cloned().flatten())
}

/// Run `f` with unqualified names fixed to `db` (None: not fixed).
pub fn with_fixed_db<T>(db: Option<String>, f: impl FnOnce() -> T) -> T {
    FIXED_DB.with(|s| s.borrow_mut().push(db));
    let r = f();
    FIXED_DB.with(|s| s.borrow_mut().pop());
    r
}

thread_local! {
    static PARAMS: std::cell::RefCell<Vec<crate::db::Params>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Run `f` with `params` bound to the statements' parameters.
pub fn with_params<T>(params: &crate::db::Params, f: impl FnOnce() -> T) -> T {
    PARAMS.with(|p| p.borrow_mut().push(params.clone()));
    let out = f();
    PARAMS.with(|p| p.borrow_mut().pop());
    out
}

/// A parameter's value: by name if bound by name, else by number; NULL if
/// unbound (as in SQLite).
fn param_value(index: usize, name: Option<&str>) -> Value {
    PARAMS.with(|p| {
        let p = p.borrow();
        let Some(params) = p.last() else {
            return Value::Null;
        };
        if let Some(n) = name {
            if let Some((_, v)) = params.named.iter().find(|(k, _)| k == n) {
                return v.clone();
            }
            if params.names_only {
                return Value::Null;
            }
        }
        params
            .positional
            .get(index.wrapping_sub(1))
            .cloned()
            .unwrap_or(Value::Null)
    })
}

/// Run `f` with `row` visible as NEW/OLD to everything bound inside it.
pub fn with_trigger_row<T>(row: TriggerRow, f: impl FnOnce() -> T) -> T {
    TRIGGER_ROWS.with(|r| r.borrow_mut().push(row));
    let out = f();
    TRIGGER_ROWS.with(|r| r.borrow_mut().pop());
    out
}

/// A row a statement makes visible by name without a FROM clause: the
/// `excluded` row and the existing row of an upsert's DO UPDATE, and the
/// changed row of RETURNING.
#[derive(Clone)]
pub struct RowContext {
    /// The qualifier that names it (`excluded`, or the table's name).
    pub name: String,
    pub columns: Vec<String>,
    pub values: Vec<Value>,
    pub rowid: Option<i64>,
    /// Whether bare column names (no qualifier) also find it.
    pub bare: bool,
    /// Each column's affinity and collation, which comparisons use.
    pub types: Vec<(Affinity, Collation)>,
}

thread_local! {
    static ROW_CONTEXTS: std::cell::RefCell<Vec<RowContext>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Run `f` with `rows` visible to the SQL it binds.
pub fn with_row_contexts<T>(rows: Vec<RowContext>, f: impl FnOnce() -> T) -> T {
    let n = rows.len();
    ROW_CONTEXTS.with(|r| r.borrow_mut().extend(rows));
    let out = f();
    ROW_CONTEXTS.with(|r| {
        let mut r = r.borrow_mut();
        let keep = r.len() - n;
        r.truncate(keep);
    });
    out
}

/// A column of a row context, by qualified or (if allowed) bare name.
fn context_value(table: Option<&str>, name: &str) -> Option<Expr> {
    ROW_CONTEXTS.with(|r| {
        let r = r.borrow();
        for ctx in r.iter().rev() {
            let applies = match table {
                Some(t) => ctx.name.eq_ignore_ascii_case(t),
                None => ctx.bare,
            };
            if !applies {
                continue;
            }
            if let Some(i) = ctx
                .columns
                .iter()
                .position(|c| c.eq_ignore_ascii_case(name))
            {
                let (aff, coll) = ctx
                    .types
                    .get(i)
                    .copied()
                    .unwrap_or((Affinity::Blob, Collation::Binary));
                return Some(Expr::Typed {
                    v: ctx.values[i].clone(),
                    aff: Some(aff),
                    coll,
                });
            }
            if let (Some(id), true) = (ctx.rowid, is_rowid_name(name)) {
                return Some(Expr::Lit(Value::Int(id)));
            }
        }
        None
    })
}

fn trigger_value(table: &str, name: &str) -> Option<Result<Expr>> {
    let which_new = if table.eq_ignore_ascii_case("new") {
        true
    } else if table.eq_ignore_ascii_case("old") {
        false
    } else {
        return None;
    };
    TRIGGER_ROWS.with(|r| {
        let r = r.borrow();
        let frame = r.last()?;
        let row = if which_new { &frame.new } else { &frame.old };
        let Some((rowid, vals)) = row else {
            return Some(Err(Error::Sql(format!("no such column: {table}.{name}"))));
        };
        let v = match frame
            .columns
            .iter()
            .position(|c| c.eq_ignore_ascii_case(name))
        {
            Some(i) => {
                return Some(Ok(Expr::Typed {
                    v: vals[i].clone(),
                    aff: None,
                    coll: frame.colls.get(i).copied().unwrap_or(Collation::Binary),
                }))
            }
            None if is_rowid_name(name) => Value::Int(*rowid),
            None => return Some(Err(Error::Sql(format!("no such column: {table}.{name}")))),
        };
        Some(Ok(Expr::Lit(v)))
    })
}

/// Bind a SELECT statement into an executable plan.
pub fn bind_select(schema: &Schema, pager: &Pager, select: &ast::Select) -> Result<Plan> {
    let mut b = Binder::new(schema, pager);
    let query = b.bind_query(select)?;
    Ok(b.finish(query))
}

impl<'a> Binder<'a> {
    /// `_pager` is unused: each table carries the pager of its own file.
    pub fn new(schema: &'a Schema, _pager: &'a Pager) -> Binder<'a> {
        Binder {
            schema,
            next_sub: 0,
            next_slot: 0,
            refs: Vec::new(),
            used: Vec::new(),
            scopes: Vec::new(),
            ctes: Vec::new(),
            aggs: Vec::new(),
            wins: Vec::new(),
            view_depth: 0,
            ordinary_err: false,
            query_depth: 0,
            virt_hit: None,
            indexed: HashMap::new(),
            work_tables: Vec::new(),
            next_work: 0,
            specials: HashMap::new(),
            cursor_tables: HashMap::new(),
            nullable: std::collections::HashSet::new(),
        }
    }

    pub fn finish(self, query: Query) -> Plan {
        Plan {
            query,
            used: self.used,
            n_agg_slots: self.next_slot,
            n_subqueries: self.next_sub,
        }
    }

    fn new_cursor(&mut self, width: usize) -> usize {
        self.used.push(vec![false; width]);
        self.used.len() - 1
    }

    // ------------------------------------------------------------ queries

    pub fn bind_query(&mut self, sel: &ast::Select) -> Result<Query> {
        let ctes_mark = self.ctes.len();
        for cte in &sel.with {
            self.ctes.push(CteDef {
                name: lower(&cte.name),
                columns: cte.columns.clone(),
                select: Rc::new(cte.select.clone()),
                ctes_len: self.ctes.len(),
                scopes_len: self.scopes.len(),
                recursive: cte.recursive && select_mentions(&cte.select, &cte.name),
            });
        }
        self.query_depth += 1;
        let result = self.bind_query_inner(sel);
        self.query_depth -= 1;
        self.ctes.truncate(ctes_mark);
        result
    }

    /// Bind the body of a recursive CTE: `init UNION [ALL] step`, where only
    /// `step` names the CTE itself.
    fn bind_recursive(
        &mut self,
        sel: &ast::Select,
        name: &str,
        rename: &[String],
    ) -> Result<Query> {
        let unsupported = |what: &str| Err(Error::Unsupported(what.into()));
        if !sel.with.is_empty() {
            return unsupported("a WITH clause inside a recursive common table expression");
        }
        if !sel.order_by.is_empty() {
            return unsupported("ORDER BY in a recursive common table expression");
        }
        let SelectBody::Compound { op, left, right } = &sel.body else {
            return Err(Error::Sql(format!("circular reference: {name}")));
        };
        let union_all = match op {
            ast::CompoundOp::UnionAll => true,
            ast::CompoundOp::Union => false,
            _ => return unsupported("a recursive common table expression that is not a UNION"),
        };
        let probe = |b: &SelectBody| {
            select_mentions(
                &ast::Select {
                    with: Vec::new(),
                    body: b.clone(),
                    order_by: Vec::new(),
                    limit: None,
                    offset: None,
                },
                name,
            )
        };
        if probe(left) {
            return unsupported("a recursive common table expression with several recursive steps");
        }
        self.query_depth += 1;
        let result = (|| {
            let init = self.bind_body(left)?;
            if !rename.is_empty() && rename.len() != init.cols.len() {
                return Err(Error::Sql(format!(
                    "table {name} has {} values for {} columns",
                    init.cols.len(),
                    rename.len()
                )));
            }
            let mut work_cols = init.cols.clone();
            for (c, n) in work_cols.iter_mut().zip(rename) {
                c.name = n.clone();
            }
            let id = self.next_work;
            self.next_work += 1;
            self.work_tables.push(WorkDef {
                name: lower(name),
                id,
                cols: work_cols,
                depth: self.query_depth,
            });
            let step = self.bind_body(right);
            self.work_tables.pop();
            let step = step?;
            if step.cols.len() != init.cols.len() {
                return Err(Error::Sql(format!(
                    "SELECTs to the left and right of {} do not have the same number of result columns",
                    if union_all { "UNION ALL" } else { "UNION" }
                )));
            }
            let cols = init.cols.clone();
            Ok(Query {
                body: Body::Recursive {
                    init: Box::new(init),
                    step: Box::new(step),
                    union_all,
                    work: id,
                },
                order_by: Vec::new(),
                limit: self.bind_opt_const(&sel.limit)?,
                offset: self.bind_opt_const(&sel.offset)?,
                cols,
            })
        })();
        self.query_depth -= 1;
        result
    }

    fn bind_query_inner(&mut self, sel: &ast::Select) -> Result<Query> {
        if let SelectBody::Core(core) = &sel.body {
            return self.bind_core(core, &sel.order_by, &sel.limit, &sel.offset);
        }
        let mut q = self.bind_body(&sel.body)?;
        let asts = leftmost_columns(&sel.body);
        for t in &sel.order_by {
            let (inner, explicit) = match &t.expr {
                ast::Expr::Collate { expr, collation } => {
                    (expr.as_ref(), Some(parse_collation(collation)?))
                }
                e => (e, None),
            };
            let n = q.cols.len();
            let idx = match inner {
                ast::Expr::Literal(Value::Int(k)) => {
                    if *k < 1 || *k as usize > n {
                        return Err(Error::Sql(format!(
                            "ORDER BY term out of range - should be between 1 and {n}"
                        )));
                    }
                    *k as usize - 1
                }
                ast::Expr::Name {
                    table: None, name, ..
                } if q.cols.iter().any(|c| c.name.eq_ignore_ascii_case(name)) => q
                    .cols
                    .iter()
                    .position(|c| c.name.eq_ignore_ascii_case(name))
                    .unwrap(),
                other => match asts.iter().position(|a| a.as_ref() == Some(other)) {
                    Some(i) => i,
                    None => {
                        return Err(Error::Sql(
                            "ORDER BY term does not match any column in the result set".into(),
                        ))
                    }
                },
            };
            q.order_by.push(OrderKey {
                src: KeySrc::Result(idx),
                desc: t.desc,
                nulls_first: t.nulls_first.unwrap_or(!t.desc),
                coll: explicit.unwrap_or(q.cols[idx].coll),
            });
        }
        q.limit = self.bind_opt_const(&sel.limit)?;
        q.offset = self.bind_opt_const(&sel.offset)?;
        Ok(q)
    }

    fn bind_opt_const(&mut self, e: &Option<ast::Expr>) -> Result<Option<Expr>> {
        match e {
            Some(e) => Ok(Some(self.bind_expr(e)?)),
            None => Ok(None),
        }
    }

    fn bind_body(&mut self, body: &SelectBody) -> Result<Query> {
        match body {
            SelectBody::Core(core) => self.bind_core(core, &[], &None, &None),
            SelectBody::Values(rows) => {
                let n = rows[0].len();
                let mut out = Vec::new();
                for row in rows {
                    if row.len() != n {
                        return Err(Error::Sql(
                            "all VALUES must have the same number of terms".into(),
                        ));
                    }
                    out.push(
                        row.iter()
                            .map(|e| self.bind_expr(e))
                            .collect::<Result<Vec<_>>>()?,
                    );
                }
                let cols = (1..=n)
                    .map(|i| ColInfo {
                        name: format!("column{i}"),
                        aff: Affinity::Blob,
                        coll: Collation::Binary,
                        declared: false,
                    })
                    .collect();
                Ok(Query {
                    body: Body::Values(out),
                    order_by: Vec::new(),
                    limit: None,
                    offset: None,
                    cols,
                })
            }
            SelectBody::Compound { op, left, right } => {
                let l = self.bind_body(left)?;
                let r = self.bind_body(right)?;
                if l.cols.len() != r.cols.len() {
                    let name = match op {
                        ast::CompoundOp::Union => "UNION",
                        ast::CompoundOp::UnionAll => "UNION ALL",
                        ast::CompoundOp::Intersect => "INTERSECT",
                        ast::CompoundOp::Except => "EXCEPT",
                    };
                    return Err(Error::Sql(format!(
                        "SELECTs to the left and right of {name} do not have the same number of result columns"
                    )));
                }
                let cols = l.cols.clone();
                Ok(Query {
                    body: Body::Compound {
                        op: *op,
                        left: Box::new(l),
                        right: Box::new(r),
                    },
                    order_by: Vec::new(),
                    limit: None,
                    offset: None,
                    cols,
                })
            }
        }
    }

    // ------------------------------------------------------------ FROM

    fn table_source(&mut self, table: &Rc<Table>, alias: Option<&str>) -> (Item, ScopeSource) {
        let ncols = table.columns.len();
        let cursor = self.new_cursor(ncols + 1);
        let name = alias.unwrap_or(&table.name).to_string();
        let src = ScopeSource {
            virt_used: Vec::new(),
            virt: None,
            gen: Vec::new(),
            cursor,
            name: lower(&name),
            cols: table
                .columns
                .iter()
                .map(|c| ScopeCol {
                    name: c.name.clone(),
                    aff: c.affinity,
                    coll: c.collation,
                    hidden: false,
                    nostar: false,
                })
                .collect(),
            rowid: if table.without_rowid {
                None
            } else {
                Some(ncols)
            },
        };
        self.cursor_tables.insert(cursor, table.clone());
        let mut src = src;
        if table.has_virtual() {
            src.gen = self.bind_generated(table, cursor);
        }
        let special = if table
            .indexes
            .iter()
            .any(|i| !i.usable && !i.cols.is_empty())
        {
            let gen = src.gen.clone();
            let sp = self.bind_special(table, cursor, &gen);
            self.specials.insert(cursor, sp.clone());
            sp
        } else {
            Vec::new()
        };
        (
            Item {
                cursor,
                name,
                kind: ItemKind::Table(table.clone()),
                left_join: false,
                ncols,
                indexed: ast::Indexed::Any,
                deps: Vec::new(),
                special,
            },
            src,
        )
    }

    /// Bind the key expressions and WHERE terms of a table's expression and
    /// partial indexes over its cursor. Uses are not recorded: they only
    /// help choose an access path.
    fn bind_special(
        &mut self,
        table: &Rc<Table>,
        cursor: usize,
        gen: &GenCols,
    ) -> Vec<SpecialIndex> {
        let mut out = Vec::new();
        let refs_len = self.refs.len();
        let before = self.used.clone();
        let virt_hit = self.virt_hit.take();
        for index in table
            .indexes
            .iter()
            .filter(|i| !i.usable && !i.cols.is_empty())
        {
            let tmp = ScopeSource {
                cursor,
                name: lower(&table.name),
                cols: table
                    .columns
                    .iter()
                    .map(|c| ScopeCol {
                        name: c.name.clone(),
                        aff: c.affinity,
                        coll: c.collation,
                        hidden: false,
                        nostar: false,
                    })
                    .collect(),
                rowid: if table.without_rowid {
                    None
                } else {
                    Some(table.columns.len())
                },
                virt: None,
                virt_used: Vec::new(),
                gen: gen.clone(),
            };
            self.scopes.push(Scope {
                sources: vec![tmp],
                aliases: Vec::new(),
            });
            let bound = (|| -> Result<SpecialIndex> {
                let mut keys = Vec::new();
                for k in 0..index.cols.len() {
                    keys.push(match index.exprs.get(k).cloned().flatten() {
                        Some(e) => Some(self.bind_expr(&e)?),
                        None => None,
                    });
                }
                let mut terms = Vec::new();
                if let Some(w) = &index.where_ {
                    let mut parts = Vec::new();
                    split_and(w, &mut parts);
                    for p in parts {
                        terms.push(self.bind_expr(p)?);
                    }
                }
                Ok(SpecialIndex {
                    index: index.clone(),
                    keys,
                    terms,
                })
            })();
            self.scopes.pop();
            if let Ok(sp) = bound {
                out.push(sp);
            }
        }
        self.take_new_uses(&before);
        self.refs.truncate(refs_len);
        self.virt_hit = virt_hit;
        out
    }

    /// Bind the expressions of a table's virtual generated columns over
    /// the table's cursor, in the order they depend on each other.
    fn bind_generated(&mut self, table: &Rc<Table>, cursor: usize) -> GenCols {
        let refs_len = self.refs.len();
        let before = self.used.clone();
        let virt_hit = self.virt_hit.take();
        let mut gen: GenCols = vec![None; table.columns.len()];
        for &i in &table.gen_order {
            let c = &table.columns[i];
            let Some(g) = c.generated.as_ref().filter(|g| !g.stored) else {
                continue;
            };
            let tmp = ScopeSource {
                cursor,
                name: lower(&table.name),
                cols: table
                    .columns
                    .iter()
                    .map(|c| ScopeCol {
                        name: c.name.clone(),
                        aff: c.affinity,
                        coll: c.collation,
                        hidden: false,
                        nostar: false,
                    })
                    .collect(),
                rowid: None,
                virt: None,
                virt_used: Vec::new(),
                gen: gen.clone(),
            };
            self.scopes.push(Scope {
                sources: vec![tmp],
                aliases: Vec::new(),
            });
            let bound = self.bind_expr(&g.expr);
            self.scopes.pop();
            let e = bound.unwrap_or(Expr::Lit(Value::Null));
            let uses = self.take_new_uses(&before);
            gen[i] = Some((
                Expr::Gen {
                    e: Box::new(e),
                    aff: c.affinity,
                    coll: c.collation,
                    cur: cursor,
                    col: i,
                },
                uses,
            ));
        }
        self.refs.truncate(refs_len);
        self.virt_hit = virt_hit;
        gen
    }

    fn query_source(
        &mut self,
        query: Query,
        correlated: bool,
        name: &str,
        rename: &[String],
    ) -> Result<(Item, ScopeSource)> {
        if !rename.is_empty() && rename.len() != query.cols.len() {
            return Err(Error::Sql(format!(
                "expected {} columns for '{}' but got {}",
                rename.len(),
                name,
                query.cols.len()
            )));
        }
        let ncols = query.cols.len();
        let cursor = self.new_cursor(ncols);
        let cols = query
            .cols
            .iter()
            .enumerate()
            .map(|(i, c)| ScopeCol {
                name: rename.get(i).cloned().unwrap_or_else(|| c.name.clone()),
                aff: c.aff,
                coll: c.coll,
                hidden: false,
                nostar: false,
            })
            .collect();
        let src = ScopeSource {
            virt_used: Vec::new(),
            virt: None,
            gen: Vec::new(),
            cursor,
            name: lower(name),
            cols,
            rowid: None,
        };
        let item = Item {
            cursor,
            name: if name.is_empty() {
                "(subquery)".to_string()
            } else {
                name.to_string()
            },
            kind: ItemKind::Sub {
                query: Box::new(query),
                correlated,
            },
            left_join: false,
            ncols,
            indexed: ast::Indexed::Any,
            deps: Vec::new(),
            special: Vec::new(),
        };
        Ok((item, src))
    }

    /// Bind a SELECT used as a FROM source. `keep_scopes` / `keep_ctes` say
    /// how much of the surrounding context it may see.
    fn bind_isolated(
        &mut self,
        sel: &ast::Select,
        keep_scopes: usize,
        keep_ctes: usize,
    ) -> Result<(Query, bool)> {
        self.isolated(keep_scopes, keep_ctes, |b| b.bind_query(sel))
    }

    fn isolated(
        &mut self,
        keep_scopes: usize,
        keep_ctes: usize,
        f: impl FnOnce(&mut Self) -> Result<Query>,
    ) -> Result<(Query, bool)> {
        self.view_depth += 1;
        if self.view_depth > 50 {
            self.view_depth -= 1;
            return Err(Error::Sql(
                "view or subquery nesting is too deep (circular view?)".into(),
            ));
        }
        let saved_scopes = self.scopes.split_off(keep_scopes.min(self.scopes.len()));
        let saved_ctes = self.ctes.split_off(keep_ctes.min(self.ctes.len()));
        let saved_aggs = std::mem::take(&mut self.aggs);
        let mark = self.refs.len();
        let first_cursor = self.used.len();
        let result = f(self);
        self.scopes.extend(saved_scopes);
        self.ctes.extend(saved_ctes);
        self.aggs = saved_aggs;
        self.view_depth -= 1;
        let correlated = self.refs[mark..].iter().any(|c| *c < first_cursor);
        Ok((result?, correlated))
    }

    fn resolve_source(&mut self, fi: &FromItem) -> Result<(Item, ScopeSource)> {
        match &fi.source {
            TableSource::Subquery(sel) => {
                let (q, correlated) =
                    self.bind_isolated(sel, self.scopes.len(), self.ctes.len())?;
                self.query_source(q, correlated, fi.alias.as_deref().unwrap_or(""), &[])
            }
            TableSource::Table { schema, name } => {
                let alias = fi.alias.as_deref();
                if schema.is_none() {
                    if let Some(w) = self
                        .work_tables
                        .iter()
                        .rev()
                        .find(|w| w.name == lower(name))
                    {
                        if w.depth != self.query_depth {
                            return Err(Error::Sql(format!(
                                "recursive reference in a subquery: {name}"
                            )));
                        }
                        let q = Query {
                            body: Body::WorkTable(w.id),
                            order_by: Vec::new(),
                            limit: None,
                            offset: None,
                            cols: w.cols.clone(),
                        };
                        // Correlated, so it is read afresh on every step.
                        return self.query_source(q, true, alias.unwrap_or(name), &[]);
                    }
                    if let Some(pos) = self.ctes.iter().rposition(|c| c.name == lower(name)) {
                        let (sel, cols, ctes_len, scopes_len, recursive) = {
                            let c = &self.ctes[pos];
                            (
                                c.select.clone(),
                                c.columns.clone(),
                                c.ctes_len,
                                c.scopes_len,
                                c.recursive,
                            )
                        };
                        let (q, correlated) = if recursive {
                            let cte_name = name.clone();
                            let rename = cols.clone();
                            self.isolated(scopes_len, ctes_len, |b| {
                                b.bind_recursive(&sel, &cte_name, &rename)
                            })?
                        } else {
                            self.bind_isolated(&sel, scopes_len, ctes_len)?
                        };
                        return self.query_source(q, correlated, alias.unwrap_or(name), &cols);
                    }
                }
                let fixed = if schema.is_none() { fixed_db() } else { None };
                let q = schema.as_deref().or(fixed.as_deref());
                if let Some(t) = self.schema.table_in(q, name)? {
                    if let ast::Indexed::By(ix) = &fi.indexed {
                        if !t.indexes.iter().any(|i| i.name.eq_ignore_ascii_case(ix)) {
                            return Err(Error::Sql(format!("no such index: {ix}")));
                        }
                    }
                    let (mut item, src) = self.table_source(&t, alias);
                    // Plans show `db.table` when the query qualified the
                    // name and gave no alias, as SQLite's do.
                    if let (None, Some(d)) = (alias, schema) {
                        item.name = format!("{d}.{name}");
                    }
                    item.indexed = fi.indexed.clone();
                    self.indexed.insert(item.cursor, fi.indexed.clone());
                    return Ok((item, src));
                }
                if let Some(v) = self.schema.view_in(q, name)? {
                    let own = self.schema.view_file(&v);
                    let (q, _) = with_fixed_db(own, || self.bind_isolated(&v.select, 0, 0))?;
                    return self.query_source(q, false, alias.unwrap_or(&v.name), &v.columns);
                }
                if let Some(why) = self.schema.broken.get(&lower(name)) {
                    return Err(Error::Unsupported(format!("table {name}: {why}")));
                }
                Err(Error::Sql(match schema {
                    Some(d) => format!("no such table: {d}.{name}"),
                    None => format!("no such table: {name}"),
                }))
            }
            TableSource::Nested(_) => unreachable!("nested joins are flattened by the caller"),
            TableSource::Function { .. } => unreachable!("table functions are bound by the caller"),
        }
    }

    /// A table-valued function in FROM (`json_each`, `json_tree`). Its
    /// arguments may read the FROM items to its left, so they are bound with
    /// the scope built so far visible; the source is re-evaluated for each
    /// row of the items it reads.
    fn table_function(
        &mut self,
        fi: &FromItem,
        name: &str,
        args: &[ast::Expr],
        scope: &mut Scope,
    ) -> Result<(Item, ScopeSource)> {
        let lname = lower(name);
        let pragma = lname
            .strip_prefix("pragma_")
            .and_then(|p| crate::pragma::PRAGMAS.iter().find(|(n, _, _)| *n == p));
        let func = match (lname.as_str(), pragma) {
            ("json_each", _) => TableFunc::JsonEach,
            ("json_tree", _) => TableFunc::JsonTree,
            (_, Some((n, _, _))) => TableFunc::Pragma(n),
            _ => return Err(Error::Sql(format!("no such table: {name}"))),
        };
        match pragma {
            Some((_, _, takes_arg)) => {
                let max = if *takes_arg { 2 } else { 0 };
                if args.len() > max {
                    return Err(Error::Sql(format!(
                        "too many arguments on {lname}() - max {max}"
                    )));
                }
            }
            None if args.is_empty() || args.len() > 2 => {
                return Err(Error::Sql(format!(
                    "wrong number of arguments to function {lname}()"
                )));
            }
            None => {}
        }
        let mark = self.refs.len();
        self.scopes.push(std::mem::take(scope));
        let bound: Result<Vec<Expr>> = args.iter().map(|a| self.bind_expr(a)).collect();
        *scope = self.scopes.pop().unwrap();
        let bound = bound?;
        let deps: Vec<usize> = {
            let mut d: Vec<usize> = self.refs[mark..]
                .iter()
                .copied()
                .filter(|c| scope.sources.iter().any(|s| s.cursor == *c))
                .collect();
            d.sort_unstable();
            d.dedup();
            d
        };
        let correlated = !self.refs[mark..].is_empty();
        let names: Vec<&str> = match pragma {
            Some((_, cols, true)) => cols.iter().copied().chain(["arg", "schema"]).collect(),
            Some((_, cols, false)) => cols.to_vec(),
            None => crate::json::TABLE_COLUMNS.to_vec(),
        };
        let visible = match pragma {
            Some((_, cols, _)) => cols.len(),
            None => 8,
        };
        let cols = names
            .iter()
            .map(|n| ColInfo {
                name: n.to_string(),
                aff: Affinity::Blob,
                coll: Collation::Binary,
                declared: true,
            })
            .collect();
        let q = Query {
            body: Body::TableFn { func, args: bound },
            order_by: Vec::new(),
            limit: None,
            offset: None,
            cols,
        };
        let alias = fi.alias.clone().unwrap_or_else(|| lower(name));
        let (mut item, mut src) = self.query_source(q, correlated, &alias, &[])?;
        for c in src.cols.iter_mut().skip(visible) {
            c.nostar = true;
        }
        src.rowid = if pragma.is_some() { None } else { Some(10) };
        item.deps = deps;
        Ok((item, src))
    }

    /// Merge a simple view or FROM-subquery into the enclosing query (as
    /// SQLite's query flattener does) instead of materializing it: its
    /// FROM items join the outer ones, its WHERE terms become outer terms,
    /// and its columns become expressions over its tables. Returns None,
    /// with nothing changed, when the subquery's shape does not allow it.
    fn try_flatten(
        &mut self,
        fi: &FromItem,
        items: &mut Vec<Item>,
        bound: &mut Vec<(Expr, Option<usize>)>,
    ) -> Result<Option<ScopeSource>> {
        if fi.join != JoinKind::Inner {
            return Ok(None);
        }
        // The file a flattened view's own names resolve in.
        let mut view_file = fixed_db();
        let (sel, name, rename, keep_scopes, keep_ctes) = match &fi.source {
            TableSource::Subquery(s) => (
                Rc::new(s.as_ref().clone()),
                fi.alias.clone().unwrap_or_default(),
                Vec::new(),
                self.scopes.len(),
                self.ctes.len(),
            ),
            TableSource::Table { schema, name } => {
                let lname = lower(name);
                if schema.is_none()
                    && (self.ctes.iter().any(|c| c.name == lname)
                        || self.work_tables.iter().any(|w| w.name == lname))
                {
                    return Ok(None);
                }
                let fixed = if schema.is_none() { fixed_db() } else { None };
                let q = schema.as_deref().or(fixed.as_deref());
                if self.schema.table_in(q, name)?.is_some() {
                    return Ok(None);
                }
                match self.schema.view_in(q, name)? {
                    Some(v) => {
                        view_file = self.schema.view_file(&v);
                        (
                            Rc::new(v.select.clone()),
                            fi.alias.clone().unwrap_or_else(|| v.name.clone()),
                            v.columns.clone(),
                            0,
                            0,
                        )
                    }
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        if !sel.with.is_empty()
            || !sel.order_by.is_empty()
            || sel.limit.is_some()
            || sel.offset.is_some()
        {
            return Ok(None);
        }
        let SelectBody::Core(core) = &sel.body else {
            return Ok(None);
        };
        if core.distinct
            || !core.group_by.is_empty()
            || core.having.is_some()
            || core.from.is_empty()
            || !flat_from(&core.from)
        {
            return Ok(None);
        }
        if self.view_depth > 50 {
            return Ok(None);
        }
        let (mark_items, mark_bound) = (items.len(), bound.len());
        let saved_scopes = self.scopes.split_off(keep_scopes.min(self.scopes.len()));
        let saved_ctes = self.ctes.split_off(keep_ctes.min(self.ctes.len()));
        let saved_aggs = std::mem::take(&mut self.aggs);
        self.view_depth += 1;
        self.ordinary_err = false;
        let attempt = with_fixed_db(view_file, || {
            self.flatten_body(core, items, bound, &rename, &name)
        });
        self.view_depth -= 1;
        self.scopes.extend(saved_scopes);
        self.ctes.extend(saved_ctes);
        self.aggs = saved_aggs;
        match attempt {
            Ok(Some(src)) => Ok(Some(src)),
            // A nested subquery failed on the ordinary path too, so falling
            // back here would fail the same way after binding everything
            // again (2^n work for n levels): report it now.
            Err(e) if self.ordinary_err => Err(e),
            // Not flattenable after all, or an error the ordinary path will
            // report: undo and fall back.
            _ => {
                items.truncate(mark_items);
                bound.truncate(mark_bound);
                Ok(None)
            }
        }
    }

    fn flatten_body(
        &mut self,
        core: &ast::SelectCore,
        items: &mut Vec<Item>,
        bound: &mut Vec<(Expr, Option<usize>)>,
        rename: &[String],
        name: &str,
    ) -> Result<Option<ScopeSource>> {
        let mut inner_scope = Scope::default();
        let mut inner_on = Vec::new();
        self.bind_from(&core.from, items, &mut inner_scope, &mut inner_on, bound)?;
        self.scopes.push(inner_scope);
        self.aggs.push(AggFrame {
            slot: 0,
            calls: Vec::new(),
            allowed: true,
        });
        // A window function makes the view unflattenable (binding fails and
        // the caller falls back to materializing it).
        self.wins.push(WinScope::default());
        type Bound = (Vec<Expr>, Vec<String>, Vec<Vec<(usize, usize)>>);
        let result = (|| -> Result<Bound> {
            for (on, left_on) in &inner_on {
                let mut parts = Vec::new();
                split_and(on, &mut parts);
                for p in parts {
                    bound.push((self.bind_expr(p)?, *left_on));
                }
            }
            if let Some(w) = &core.where_ {
                let mut parts = Vec::new();
                split_and(w, &mut parts);
                for p in parts {
                    bound.push((self.bind_expr(p)?, None));
                }
            }
            let mut exprs = Vec::new();
            let mut names = Vec::new();
            let mut reads = Vec::new();
            for rc in &core.columns {
                match rc {
                    ResultColumn::Star | ResultColumn::TableStar(_) => {
                        let want = match rc {
                            ResultColumn::TableStar(t) => Some(lower(t)),
                            _ => None,
                        };
                        let scope = self.scopes.pop().unwrap();
                        for src in &scope.sources {
                            if want.as_ref().is_some_and(|w| *w != src.name) {
                                continue;
                            }
                            for (ci, c) in src.cols.iter().enumerate() {
                                if (c.hidden && want.is_none()) || c.nostar {
                                    continue;
                                }
                                let before = self.used.clone();
                                exprs.push(self.make_col(src, ci));
                                reads.push(self.take_new_uses(&before));
                                names.push(c.name.clone());
                            }
                        }
                        self.scopes.push(scope);
                    }
                    ResultColumn::Expr { expr, alias, text } => {
                        self.virt_hit = None;
                        let before = self.used.clone();
                        let e = self.bind_expr(expr)?;
                        reads.push(self.take_new_uses(&before));
                        let virt_name = self.virt_hit.take();
                        names.push(match (alias, expr) {
                            (Some(a), _) => a.clone(),
                            (None, ast::Expr::Name { .. }) if virt_name.is_some() => {
                                virt_name.unwrap()
                            }
                            (None, ast::Expr::Name { name, .. }) => match &e {
                                Expr::Col { cur, col, .. } => {
                                    self.column_name(*cur, *col).unwrap_or_else(|| name.clone())
                                }
                                _ => name.clone(),
                            },
                            _ => text.clone(),
                        });
                        exprs.push(e);
                    }
                }
            }
            Ok((exprs, names, reads))
        })();
        let frame = self.aggs.pop().unwrap();
        self.wins.pop();
        self.scopes.pop();
        let (exprs, mut names, reads) = result?;
        if !frame.calls.is_empty() || exprs.is_empty() {
            return Ok(None);
        }
        if !rename.is_empty() {
            if rename.len() != exprs.len() {
                return Ok(None);
            }
            names = rename.to_vec();
        }
        let cols = names
            .into_iter()
            .zip(&exprs)
            .map(|(n, e)| ScopeCol {
                name: n,
                aff: affinity(e),
                coll: collation(e).map_or(Collation::Binary, |c| c.0),
                hidden: false,
                nostar: false,
            })
            .collect();
        Ok(Some(ScopeSource {
            cursor: usize::MAX,
            name: lower(name),
            cols,
            rowid: None,
            virt: Some(exprs),
            virt_used: reads,
            gen: Vec::new(),
        }))
    }

    /// The (cursor, column) uses added since `before`, which are undone.
    fn take_new_uses(&mut self, before: &[Vec<bool>]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (c, cols) in self.used.iter_mut().enumerate() {
            for (k, u) in cols.iter_mut().enumerate() {
                let was = before
                    .get(c)
                    .and_then(|b| b.get(k))
                    .copied()
                    .unwrap_or(false);
                if *u && !was {
                    out.push((c, k));
                    *u = false;
                }
            }
        }
        out
    }

    fn make_col(&mut self, src: &ScopeSource, col: usize) -> Expr {
        if let Some(Some((e, uses))) = src.gen.get(col) {
            for (c, k) in uses {
                self.used[*c][*k] = true;
            }
            self.refs.push(src.cursor);
            self.virt_hit = src.cols.get(col).map(|c| c.name.clone());
            return e.clone();
        }
        if let Some(v) = &src.virt {
            let e = v[col].clone();
            for (c, k) in &src.virt_used[col] {
                self.used[*c][*k] = true;
            }
            let mut r = Vec::new();
            refs(&e, &mut r);
            self.refs.extend(r);
            self.virt_hit = src.cols.get(col).map(|c| c.name.clone());
            return e;
        }
        self.refs.push(src.cursor);
        self.used[src.cursor][col] = true;
        match src.cols.get(col) {
            Some(c) => Expr::Col {
                cur: src.cursor,
                col,
                aff: c.aff,
                coll: c.coll,
            },
            None => Expr::Col {
                cur: src.cursor,
                col,
                aff: Affinity::Integer,
                coll: Collation::Binary,
            },
        }
    }

    fn bind_from(
        &mut self,
        list: &[FromItem],
        items: &mut Vec<Item>,
        scope: &mut Scope,
        on_asts: &mut Vec<(ast::Expr, Option<usize>)>,
        bound: &mut Vec<(Expr, Option<usize>)>,
    ) -> Result<()> {
        for fi in list {
            if let TableSource::Nested(inner) = &fi.source {
                if fi.join != JoinKind::Inner || fi.natural || !fi.using.is_empty() {
                    return Err(Error::Unsupported(
                        "a parenthesised join on the right of an outer join".into(),
                    ));
                }
                self.bind_from(inner, items, scope, on_asts, bound)?;
                if let Some(on) = &fi.on {
                    on_asts.push((on.clone(), None));
                }
                continue;
            }
            let has_right = list.iter().any(|f| f.join == JoinKind::Right);
            // `FROM pragma_x` without arguments, unless something else
            // has that name.
            let no_args: Vec<ast::Expr> = Vec::new();
            let eponymous = match &fi.source {
                TableSource::Table { schema: None, name }
                    if lower(name).starts_with("pragma_")
                        && self.schema.table(name).is_none()
                        && self.schema.view(name).is_none()
                        && !self.ctes.iter().any(|c| c.name == lower(name)) =>
                {
                    Some((name, &no_args))
                }
                _ => None,
            };
            let func = match &fi.source {
                TableSource::Function { name, args } => Some((name, args)),
                _ => eponymous,
            };
            if let Some((name, args)) = func {
                if has_right {
                    return Err(Error::Unsupported(
                        "a table-valued function in a RIGHT JOIN".into(),
                    ));
                }
                let (mut item, src) = self.table_function(fi, name, args, scope)?;
                let idx = items.len();
                let mut left_on = None;
                match fi.join {
                    JoinKind::Inner => {}
                    JoinKind::Left => {
                        item.left_join = true;
                        self.nullable.insert(item.cursor);
                        left_on = Some(idx);
                    }
                    _ => return Err(Error::Unsupported("this join with a table function".into())),
                }
                items.push(item);
                scope.sources.push(src);
                let last = scope.sources.len() - 1;
                self.join_columns(fi, scope, last, left_on, bound)?;
                if let Some(on) = &fi.on {
                    on_asts.push((on.clone(), left_on));
                }
                continue;
            }
            if !has_right {
                if let Some(src) = self.try_flatten(fi, items, bound)? {
                    scope.sources.push(src);
                    let last = scope.sources.len() - 1;
                    self.join_columns(fi, scope, last, None, bound)?;
                    if let Some(on) = &fi.on {
                        on_asts.push((on.clone(), None));
                    }
                    continue;
                }
            }
            let (mut item, src) = self.resolve_source(fi).inspect_err(|_| {
                self.ordinary_err = true;
            })?;
            let idx = items.len();
            let mut left_on = None;
            match fi.join {
                JoinKind::Inner => {}
                JoinKind::Left => {
                    item.left_join = true;
                    self.nullable.insert(item.cursor);
                    left_on = Some(idx);
                }
                JoinKind::Right => {
                    // `a RIGHT JOIN b` is `b LEFT JOIN a`; only supported
                    // when a is the single table before it.
                    if items.len() != 1 || items[0].left_join {
                        return Err(Error::Unsupported(
                            "RIGHT JOIN after more than one table".into(),
                        ));
                    }
                    items[0].left_join = true;
                    self.nullable.insert(items[0].cursor);
                    items.insert(0, item);
                    scope.sources.push(src);
                    let last = scope.sources.len() - 1;
                    self.join_columns(fi, scope, last, Some(1), bound)?;
                    if let Some(on) = &fi.on {
                        on_asts.push((on.clone(), Some(1)));
                    }
                    // Keep `*` in declaration order: scope order is
                    // unchanged, only the loop order was swapped.
                    continue;
                }
                JoinKind::Full => return Err(Error::Unsupported("FULL OUTER JOIN".into())),
            }
            items.push(item);
            scope.sources.push(src);
            let last = scope.sources.len() - 1;
            self.join_columns(fi, scope, last, left_on, bound)?;
            if let Some(on) = &fi.on {
                on_asts.push((on.clone(), left_on));
            }
        }
        Ok(())
    }

    /// Turn USING / NATURAL into equality terms and hide the right-hand
    /// copies of the merged columns.
    fn join_columns(
        &mut self,
        fi: &FromItem,
        scope: &mut Scope,
        right: usize,
        left_on: Option<usize>,
        bound: &mut Vec<(Expr, Option<usize>)>,
    ) -> Result<()> {
        let names: Vec<String> = if fi.natural {
            scope.sources[right]
                .cols
                .iter()
                .filter(|c| {
                    scope.sources[..right].iter().any(|s| {
                        s.cols
                            .iter()
                            .any(|l| !l.hidden && !l.nostar && l.name.eq_ignore_ascii_case(&c.name))
                    })
                })
                .map(|c| c.name.clone())
                .collect()
        } else {
            fi.using.clone()
        };
        for name in names {
            let rcol = scope.sources[right]
                .cols
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(&name))
                .ok_or_else(|| {
                    Error::Sql(format!(
                        "cannot join using column {name} - column not present in both tables"
                    ))
                })?;
            let mut found = None;
            for (si, s) in scope.sources[..right].iter().enumerate() {
                if let Some(ci) = s
                    .cols
                    .iter()
                    .position(|c| !c.hidden && c.name.eq_ignore_ascii_case(&name))
                {
                    found = Some((si, ci));
                    break;
                }
            }
            let (lsrc, lcol) = found.ok_or_else(|| {
                Error::Sql(format!(
                    "cannot join using column {name} - column not present in both tables"
                ))
            })?;
            let l = self.make_col(&scope.sources[lsrc], lcol);
            let r = self.make_col(&scope.sources[right], rcol);
            let aff = cmp_affinity_exprs(&l, &r);
            let coll = cmp_collation(&l, &r);
            bound.push((
                Expr::Cmp {
                    op: BinaryOp::Eq,
                    l: Box::new(l),
                    r: Box::new(r),
                    aff,
                    coll,
                },
                left_on,
            ));
            scope.sources[right].cols[rcol].hidden = true;
        }
        Ok(())
    }

    // ------------------------------------------------------------ SELECT core

    fn bind_core(
        &mut self,
        core: &ast::SelectCore,
        order_by: &[ast::OrderTerm],
        limit: &Option<ast::Expr>,
        offset: &Option<ast::Expr>,
    ) -> Result<Query> {
        let mut items = Vec::new();
        let mut scope = Scope::default();
        let mut on_asts = Vec::new();
        let mut bound = Vec::new();
        self.bind_from(&core.from, &mut items, &mut scope, &mut on_asts, &mut bound)?;
        for rc in &core.columns {
            if let ResultColumn::Expr {
                expr,
                alias: Some(a),
                ..
            } = rc
            {
                scope.aliases.push((lower(a), expr.clone()));
            }
        }
        self.scopes.push(scope);
        let slot = self.next_slot;
        self.next_slot += 1;
        self.aggs.push(AggFrame {
            slot,
            calls: Vec::new(),
            allowed: true,
        });
        self.wins.push(WinScope {
            named: core.windows.clone(),
            ..Default::default()
        });
        let result = self.bind_core_clauses(core, order_by, limit, offset, items, on_asts, bound);
        let wins = self.wins.pop().unwrap();
        self.aggs.pop();
        self.scopes.pop();
        let mut q = result?;
        if let Body::Core(c) = &mut q.body {
            c.windows = wins.calls;
        }
        Ok(q)
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_core_clauses(
        &mut self,
        core: &ast::SelectCore,
        order_by: &[ast::OrderTerm],
        limit: &Option<ast::Expr>,
        offset: &Option<ast::Expr>,
        items: Vec<Item>,
        on_asts: Vec<(ast::Expr, Option<usize>)>,
        mut bound: Vec<(Expr, Option<usize>)>,
    ) -> Result<Query> {
        // Result columns (aggregates and window functions allowed).
        self.wins.last_mut().unwrap().allowed = true;
        let mut results = Vec::new();
        let mut cols = Vec::new();
        let mut col_asts: Vec<Option<ast::Expr>> = Vec::new();
        for rc in &core.columns {
            match rc {
                ResultColumn::Star | ResultColumn::TableStar(_) => {
                    let want = match rc {
                        ResultColumn::TableStar(t) => Some(lower(t)),
                        _ => None,
                    };
                    let scope = self.scopes.pop().unwrap();
                    let mut any = false;
                    for src in &scope.sources {
                        if want.as_ref().is_some_and(|w| *w != src.name) {
                            continue;
                        }
                        any = true;
                        for (ci, c) in src.cols.iter().enumerate() {
                            if (c.hidden && want.is_none()) || c.nostar {
                                continue;
                            }
                            results.push(self.make_col(src, ci));
                            cols.push(ColInfo {
                                name: c.name.clone(),
                                aff: c.aff,
                                coll: c.coll,
                                declared: true,
                            });
                            col_asts.push(None);
                        }
                    }
                    let empty = scope.sources.is_empty();
                    self.scopes.push(scope);
                    if !any {
                        return Err(match want {
                            Some(w) => Error::Sql(format!("no such table: {w}")),
                            None if empty => Error::Sql("no tables specified".into()),
                            None => Error::Sql("no columns to select".into()),
                        });
                    }
                }
                ResultColumn::Expr { expr, alias, text } => {
                    self.virt_hit = None;
                    let e = self.bind_expr(expr)?;
                    let virt_name = self.virt_hit.take();
                    let name = match (alias, expr) {
                        (Some(a), _) => a.clone(),
                        (None, ast::Expr::Name { .. }) if virt_name.is_some() => virt_name.unwrap(),
                        (None, ast::Expr::Name { name, .. }) => match &e {
                            Expr::Col { cur, col, .. } => {
                                self.column_name(*cur, *col).unwrap_or_else(|| name.clone())
                            }
                            _ => name.clone(),
                        },
                        _ => text.clone(),
                    };
                    cols.push(ColInfo {
                        name,
                        aff: affinity(&e),
                        coll: collation(&e).map_or(Collation::Binary, |c| c.0),
                        declared: decl_affinity(&e).is_some(),
                    });
                    results.push(e);
                    col_asts.push(Some(expr.clone()));
                }
            }
        }

        // WHERE and ON terms (no aggregates).
        self.aggs.last_mut().unwrap().allowed = false;
        self.wins.last_mut().unwrap().allowed = false;
        for (on, left_on) in &on_asts {
            let mut parts = Vec::new();
            split_and(on, &mut parts);
            for p in parts {
                bound.push((self.bind_expr(p)?, *left_on));
            }
        }
        if let Some(w) = &core.where_ {
            let mut parts = Vec::new();
            split_and(w, &mut parts);
            for p in parts {
                bound.push((self.bind_expr(p)?, None));
            }
        }

        // GROUP BY.
        let mut group_by = Vec::new();
        for g in &core.group_by {
            let e = match g {
                ast::Expr::Literal(Value::Int(k)) => {
                    if *k < 1 || *k as usize > results.len() {
                        return Err(Error::Sql(format!(
                            "GROUP BY term out of range - should be between 1 and {}",
                            results.len()
                        )));
                    }
                    results[*k as usize - 1].clone()
                }
                other => self.bind_expr(other)?,
            };
            if contains_agg(&e) {
                return Err(Error::Sql(
                    "aggregate functions are not allowed in the GROUP BY clause".into(),
                ));
            }
            let coll = collation(&e).map_or(Collation::Binary, |c| c.0);
            group_by.push((e, coll));
        }

        // HAVING and ORDER BY (aggregates allowed again).
        self.aggs.last_mut().unwrap().allowed = true;
        let having = match &core.having {
            Some(h) => Some(self.bind_expr(h)?),
            None => None,
        };
        let mut keys = Vec::new();
        self.wins.last_mut().unwrap().allowed = true;
        for t in order_by {
            let (inner, explicit) = match &t.expr {
                ast::Expr::Collate { expr, collation } => {
                    (expr.as_ref(), Some(parse_collation(collation)?))
                }
                e => (e, None),
            };
            let n = results.len();
            let src = match inner {
                ast::Expr::Literal(Value::Int(k)) => {
                    if *k < 1 || *k as usize > n {
                        return Err(Error::Sql(format!(
                            "ORDER BY term out of range - should be between 1 and {n}"
                        )));
                    }
                    KeySrc::Result(*k as usize - 1)
                }
                other => {
                    let by_alias = match other {
                        ast::Expr::Name {
                            table: None, name, ..
                        } => core
                            .columns
                            .iter()
                            .enumerate()
                            .find_map(|(i, rc)| match rc {
                                ResultColumn::Expr { alias: Some(a), .. }
                                    if a.eq_ignore_ascii_case(name) =>
                                {
                                    // Position after star expansion.
                                    col_asts
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, a)| a.is_some())
                                        .nth(
                                            core.columns[..i]
                                                .iter()
                                                .filter(|c| matches!(c, ResultColumn::Expr { .. }))
                                                .count(),
                                        )
                                        .map(|(pos, _)| pos)
                                }
                                _ => None,
                            }),
                        _ => None,
                    };
                    match by_alias
                        .or_else(|| col_asts.iter().position(|a| a.as_ref() == Some(other)))
                    {
                        Some(i) => KeySrc::Result(i),
                        None => KeySrc::Expr(self.bind_expr(other)?),
                    }
                }
            };
            let coll = explicit.unwrap_or_else(|| {
                let e = match &src {
                    KeySrc::Result(i) => &results[*i],
                    KeySrc::Expr(e) => e,
                };
                collation(e).map_or(Collation::Binary, |c| c.0)
            });
            keys.push(OrderKey {
                src,
                desc: t.desc,
                nulls_first: t.nulls_first.unwrap_or(!t.desc),
                coll,
            });
        }
        self.aggs.last_mut().unwrap().allowed = false;
        self.wins.last_mut().unwrap().allowed = false;
        let limit = self.bind_opt_const(limit)?;
        let offset = self.bind_opt_const(offset)?;

        let frame = self.aggs.last_mut().unwrap();
        let calls = std::mem::take(&mut frame.calls);
        let slot = frame.slot;
        let agg = if !group_by.is_empty() || !calls.is_empty() || having.is_some() {
            Some(Agg {
                slot,
                group_by,
                sorted: false,
                calls,
                having,
            })
        } else {
            None
        };

        let (mut sources, const_filters) = self.plan_joins(items, bound)?;
        let windowed = !self.wins.last().unwrap().calls.is_empty();
        // A query over one table is planned with SQLite's cost model, which
        // also weighs sorting against reading an index in order.
        let mut order_prefix = 0;
        let mut ordered_single = false;
        let single = sources.len() == 1
            && !sources[0].left_join
            && matches!(sources[0].kind, SourceKind::Table { .. });
        let mut distinct_free = false;
        let mut order_by_distinct = false;
        let mut group_sorted = false;
        if let Some(a) = agg.as_ref().filter(|_| single) {
            // GROUP BY is planned as an order the rows may arrive in (any
            // term order); a plain aggregate as no order at all.
            let gkeys: Vec<OrderKey> = a
                .group_by
                .iter()
                .map(|(_, coll)| OrderKey {
                    src: KeySrc::Result(0),
                    desc: false,
                    nulls_first: true,
                    coll: *coll,
                })
                .collect();
            let gexprs: Vec<Expr> = a.group_by.iter().map(|(e, _)| e.clone()).collect();
            // `SELECT count(*) FROM t` and nothing else: SQLite counts the
            // entries of its narrowest index (isSimpleCount).
            let simple_count = core.where_.is_none()
                && core.having.is_none()
                && a.group_by.is_empty()
                && results.len() == 1
                && matches!(results[0], Expr::Agg { .. })
                && a.calls.len() == 1
                && a.calls[0].func == crate::func::AggFunc::CountStar
                && !a.calls[0].distinct
                && a.calls[0].filter.is_none();
            if simple_count && self.plan_simple_count(&mut sources[0]) {
                ordered_single = true;
            } else if let Some(p) = self.plan_single(
                &mut sources[0],
                &gkeys,
                &gexprs,
                single::Mode::Group,
                None,
                None,
                results.len(),
            ) {
                ordered_single = true;
                group_sorted = !gkeys.is_empty() && p.sat == gkeys.len();
            }
        }
        if single && agg.is_none() {
            let use_keys = !windowed;
            let exprs: Vec<Expr> = if use_keys {
                keys.iter()
                    .map(|k| match &k.src {
                        KeySrc::Result(i) => results[*i].clone(),
                        KeySrc::Expr(e) => e.clone(),
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let okeys: &[OrderKey] = if use_keys { &keys } else { &[] };
            let limit_est = match &limit {
                Some(Expr::Lit(Value::Int(n))) if *n > 0 => Some(crate::cost::log_est(*n as u64)),
                _ => None,
            };
            let distinct_rs = (core.distinct && !windowed).then_some(&results[..]);
            // SELECT DISTINCT whose ORDER BY is exactly its result list:
            // SQLite turns it into a GROUP BY, whose sort serves both.
            let distinct_as_group = core.distinct
                && !windowed
                && !keys.is_empty()
                && keys.len() == results.len()
                && keys.iter().enumerate().all(|(i, k)| {
                    !k.desc
                        && k.nulls_first
                        && k.coll == collation(&results[i]).map_or(Collation::Binary, |c| c.0)
                        && match &k.src {
                            KeySrc::Result(j) => *j == i,
                            KeySrc::Expr(e) => same_expr(e, &results[i]),
                        }
                });
            if distinct_as_group {
                if let Some(p) = self.plan_single(
                    &mut sources[0],
                    &keys,
                    &exprs,
                    single::Mode::Distinct,
                    None,
                    None,
                    results.len(),
                ) {
                    ordered_single = true;
                    if p.sat == keys.len() {
                        distinct_free = true;
                        if p.sorted {
                            keys.clear();
                        }
                    } else {
                        order_by_distinct = true;
                    }
                }
            } else if let Some(p) = self.plan_single(
                &mut sources[0],
                okeys,
                &exprs,
                single::Mode::Order,
                limit_est,
                distinct_rs,
                results.len(),
            ) {
                ordered_single = true;
                distinct_free = p.distinct_free;
                let sat = p.sat;
                if use_keys && !keys.is_empty() {
                    if sat >= keys.len() {
                        keys.clear();
                    } else {
                        order_prefix = sat;
                    }
                }
            }
        }
        // Group without a hash table when the outermost loop delivers rows
        // in GROUP BY order.
        let mut agg = agg;
        if group_sorted {
            if let Some(a) = agg.as_mut() {
                a.sorted = true;
            }
        }
        if let Some(a) = agg
            .as_mut()
            .filter(|a| !a.group_by.is_empty() && !ordered_single)
        {
            let gkeys: Vec<OrderKey> = a
                .group_by
                .iter()
                .map(|(_, coll)| OrderKey {
                    src: KeySrc::Result(0),
                    desc: false,
                    nulls_first: true,
                    coll: *coll,
                })
                .collect();
            let exprs: Vec<Expr> = a.group_by.iter().map(|(e, _)| e.clone()).collect();
            if self.deliver_order(&mut sources, &gkeys, &exprs, false) {
                a.sorted = true;
            }
        }
        // Skip the sort when the outermost loop already delivers rows in
        // ORDER BY order (an index or rowid scan, possibly backwards).
        // (Window functions reorder rows, so the sort must stay.)
        if agg.is_none() && !keys.is_empty() && !windowed && !ordered_single {
            let exprs: Vec<Expr> = keys
                .iter()
                .map(|k| match &k.src {
                    KeySrc::Result(i) => results[*i].clone(),
                    KeySrc::Expr(e) => e.clone(),
                })
                .collect();
            if self.deliver_order(&mut sources, &keys, &exprs, true) {
                keys.clear();
            }
        }
        Ok(Query {
            body: Body::Core(Box::new(Core {
                sources,
                const_filters,
                results,
                distinct: core.distinct,
                agg,
                windows: Vec::new(),
                order_prefix,
                distinct_free,
                order_by_distinct,
            })),
            order_by: keys,
            limit,
            offset,
            cols,
        })
    }

    /// A plain column reference that can never be NULL.
    fn never_null(&self, e: &Expr) -> bool {
        let Expr::Col { cur, col, .. } = strip_collate_ref(e) else {
            return false;
        };
        if self.nullable.contains(cur) {
            return false;
        }
        let Some(t) = self.cursor_tables.get(cur) else {
            return false;
        };
        if !t.without_rowid && (*col == t.columns.len() || Some(*col) == t.ipk) {
            return true;
        }
        t.columns
            .get(*col)
            .is_some_and(|c| c.not_null && c.generated.is_none())
            || (t.without_rowid && t.pk.iter().any(|p| p.col == *col))
    }

    fn column_name(&self, cur: usize, col: usize) -> Option<String> {
        for scope in self.scopes.iter().rev() {
            for s in &scope.sources {
                if s.cursor == cur {
                    return s.cols.get(col).map(|c| c.name.clone());
                }
            }
        }
        None
    }

    // ------------------------------------------------------------ expressions

    fn resolve_name(&mut self, table: Option<&str>, name: &str, dq: bool) -> Result<Expr> {
        // Inside a trigger, NEW.x and OLD.x are the row being changed.
        if let Some(t) = table {
            if let Some(v) = trigger_value(t, name) {
                return v;
            }
        }
        let want = table.map(lower);
        for depth in (0..self.scopes.len()).rev() {
            let mut found: Option<(usize, usize)> = None;
            let mut ambiguous = false;
            let scope = &self.scopes[depth];
            for (si, src) in scope.sources.iter().enumerate() {
                if want.as_ref().is_some_and(|w| *w != src.name) {
                    continue;
                }
                let hit = src
                    .cols
                    .iter()
                    .position(|c| {
                        c.name.eq_ignore_ascii_case(name) && (want.is_some() || !c.hidden)
                    })
                    .or_else(|| if is_rowid_name(name) { src.rowid } else { None });
                if let Some(ci) = hit {
                    if found.is_some() {
                        ambiguous = true;
                    }
                    found.get_or_insert((si, ci));
                }
            }
            if ambiguous {
                return Err(Error::Sql(format!("ambiguous column name: {name}")));
            }
            if let Some((si, ci)) = found {
                let scope = std::mem::take(&mut self.scopes[depth]);
                let e = self.make_col(&scope.sources[si], ci);
                self.scopes[depth] = scope;
                return Ok(e);
            }
            if depth + 1 == self.scopes.len() && want.is_none() {
                let alias = self.scopes[depth]
                    .aliases
                    .iter()
                    .position(|(a, _)| a.eq_ignore_ascii_case(name));
                if let Some(i) = alias {
                    // Bind the aliased expression with aliases switched
                    // off, so `SELECT a AS a` cannot recurse.
                    let aliases = std::mem::take(&mut self.scopes[depth].aliases);
                    let r = self.bind_expr(&aliases[i].1);
                    self.scopes[depth].aliases = aliases;
                    return r;
                }
            }
        }
        if let Some(v) = context_value(table, name) {
            return Ok(v);
        }
        if dq && table.is_none() {
            return Ok(Expr::Lit(Value::text(name)));
        }
        Err(Error::Sql(match table {
            Some(t) => format!("no such column: {t}.{name}"),
            None => format!("no such column: {name}"),
        }))
    }

    fn bind_subquery(&mut self, sel: &ast::Select, list: bool) -> Result<Rc<Subquery>> {
        let mark = self.refs.len();
        let first_cursor = self.used.len();
        let query = self.bind_query(sel)?;
        let mut outer_refs: Vec<usize> = self.refs[mark..]
            .iter()
            .copied()
            .filter(|c| *c < first_cursor)
            .collect();
        outer_refs.sort_unstable();
        outer_refs.dedup();
        let id = self.next_sub;
        self.next_sub += 1;
        Ok(Rc::new(Subquery {
            id,
            query,
            outer_refs,
            list,
        }))
    }

    fn cmp(&mut self, op: BinaryOp, l: Expr, r: Expr) -> Expr {
        let aff = cmp_affinity_exprs(&l, &r);
        let coll = cmp_collation(&l, &r);
        Expr::Cmp {
            op,
            l: Box::new(l),
            r: Box::new(r),
            aff,
            coll,
        }
    }

    pub fn bind_expr(&mut self, e: &ast::Expr) -> Result<Expr> {
        Ok(match e {
            ast::Expr::Literal(v) => Expr::Lit(v.clone()),
            ast::Expr::Param { index, name } => Expr::Lit(param_value(*index, name.as_deref())),
            ast::Expr::Name { table, name, dq } => {
                self.resolve_name(table.as_deref(), name, *dq)?
            }
            ast::Expr::Unary(op, a) => Expr::Unary(*op, Box::new(self.bind_expr(a)?)),
            ast::Expr::Binary(op, a, b) => {
                let l = self.bind_expr(a)?;
                let r = self.bind_expr(b)?;
                match op {
                    BinaryOp::And => Expr::And(Box::new(l), Box::new(r)),
                    BinaryOp::Or => Expr::Or(Box::new(l), Box::new(r)),
                    op if op.is_comparison() => self.cmp(*op, l, r),
                    op => Expr::Arith(*op, Box::new(l), Box::new(r)),
                }
            }
            ast::Expr::IsNull { expr, negated } => {
                let e = self.bind_expr(expr)?;
                // Like SQLite, `x IS [NOT] NULL` on a column that can never
                // be NULL (the rowid, a NOT NULL column, a WITHOUT ROWID
                // key) is a constant, unless an outer join can null it.
                if self.never_null(&e) {
                    Expr::Lit(Value::Int(*negated as i64))
                } else {
                    Expr::IsNull(Box::new(e), *negated)
                }
            }
            ast::Expr::Between {
                expr,
                lo,
                hi,
                negated,
            } => {
                let e = self.bind_expr(expr)?;
                let lo = self.bind_expr(lo)?;
                let hi = self.bind_expr(hi)?;
                let lo_cmp = (cmp_affinity_exprs(&e, &lo), cmp_collation(&e, &lo));
                let hi_cmp = (cmp_affinity_exprs(&e, &hi), cmp_collation(&e, &hi));
                Expr::Between {
                    e: Box::new(e),
                    lo: Box::new(lo),
                    hi: Box::new(hi),
                    negated: *negated,
                    lo_cmp,
                    hi_cmp,
                }
            }
            ast::Expr::InList {
                expr,
                list,
                negated,
            } => {
                let e = self.bind_expr(expr)?;
                let list = list
                    .iter()
                    .map(|x| self.bind_expr(x))
                    .collect::<Result<Vec<_>>>()?;
                let aff = cmp_affinity(affinity(&e), Affinity::Blob);
                let coll = collation(&e).map_or(Collation::Binary, |c| c.0);
                Expr::InList {
                    e: Box::new(e),
                    list,
                    negated: *negated,
                    aff,
                    coll,
                }
            }
            ast::Expr::InSelect {
                expr,
                select,
                negated,
            } => self.bind_in_select(expr, select, *negated)?,
            ast::Expr::InTable {
                expr,
                table,
                negated,
            } => {
                let sel = ast::Select {
                    with: Vec::new(),
                    body: SelectBody::Core(Box::new(ast::SelectCore {
                        distinct: false,
                        columns: vec![ResultColumn::Star],
                        from: vec![FromItem {
                            join: JoinKind::Inner,
                            natural: false,
                            source: TableSource::Table {
                                schema: None,
                                name: table.clone(),
                            },
                            alias: None,
                            on: None,
                            using: Vec::new(),
                            indexed: ast::Indexed::Any,
                        }],
                        where_: None,
                        group_by: Vec::new(),
                        having: None,
                        windows: Vec::new(),
                    })),
                    order_by: Vec::new(),
                    limit: None,
                    offset: None,
                };
                self.bind_in_select(expr, &sel, *negated)?
            }
            ast::Expr::Like {
                op,
                expr,
                pattern,
                escape,
                negated,
            } => {
                if matches!(op, LikeOp::Regexp | LikeOp::Match) {
                    return Err(Error::Unsupported("REGEXP and MATCH operators".into()));
                }
                let esc = match escape {
                    Some(x) => Some(Box::new(self.bind_expr(x)?)),
                    None => None,
                };
                Expr::Like {
                    op: *op,
                    e: Box::new(self.bind_expr(expr)?),
                    pat: Box::new(self.bind_expr(pattern)?),
                    esc,
                    negated: *negated,
                }
            }
            ast::Expr::Case {
                operand,
                whens,
                else_,
            } => {
                let operand = match operand {
                    Some(o) => Some(Box::new(self.bind_expr(o)?)),
                    None => None,
                };
                let mut out = Vec::new();
                for (w, t) in whens {
                    let when = self.bind_expr(w)?;
                    let then = self.bind_expr(t)?;
                    let (aff, coll) = match &operand {
                        Some(o) => (cmp_affinity_exprs(o, &when), cmp_collation(o, &when)),
                        None => (Affinity::Blob, Collation::Binary),
                    };
                    out.push(CaseWhen {
                        when,
                        then,
                        aff,
                        coll,
                    });
                }
                let else_ = match else_ {
                    Some(x) => Some(Box::new(self.bind_expr(x)?)),
                    None => None,
                };
                Expr::Case {
                    operand,
                    whens: out,
                    else_,
                }
            }
            ast::Expr::Cast { expr, type_name } => Expr::Cast(
                Box::new(self.bind_expr(expr)?),
                Affinity::from_decl_type(type_name),
            ),
            ast::Expr::Collate { expr, collation } => {
                Expr::Collate(Box::new(self.bind_expr(expr)?), parse_collation(collation)?)
            }
            ast::Expr::Subquery(sel) => {
                let sub = self.bind_subquery(sel, false)?;
                if sub.query.cols.len() != 1 {
                    return Err(Error::Sql(format!(
                        "sub-select returns {} columns - expected 1",
                        sub.query.cols.len()
                    )));
                }
                Expr::Subquery(sub)
            }
            ast::Expr::Exists(sel) => Expr::Exists(self.bind_subquery(sel, false)?),
            ast::Expr::Function {
                name,
                args,
                distinct,
                star,
                filter,
                over: Some(spec),
            } => self.bind_window(name, args, *distinct, *star, filter.as_deref(), spec)?,
            ast::Expr::Function {
                name,
                args,
                distinct,
                star,
                filter,
                over: None,
            } => self.bind_function(name, args, *distinct, *star, filter.as_deref())?,
        })
    }

    fn bind_in_select(
        &mut self,
        expr: &ast::Expr,
        select: &ast::Select,
        negated: bool,
    ) -> Result<Expr> {
        let e = self.bind_expr(expr)?;
        let sub = self.bind_subquery(select, true)?;
        if sub.query.cols.len() != 1 {
            return Err(Error::Sql(format!(
                "sub-select returns {} columns - expected 1",
                sub.query.cols.len()
            )));
        }
        let c0 = &sub.query.cols[0];
        let aff = cmp_affinity_of(
            decl_affinity(&e),
            affinity(&e),
            c0.declared.then_some(c0.aff),
            c0.aff,
        );
        let coll = collation(&e).map_or(sub.query.cols[0].coll, |c| c.0);
        Ok(Expr::InSub {
            e: Box::new(e),
            sub,
            negated,
            aff,
            coll,
        })
    }

    fn bind_window(
        &mut self,
        name: &str,
        args: &[ast::Expr],
        distinct: bool,
        star: bool,
        filter: Option<&ast::Expr>,
        spec: &ast::WindowSpec,
    ) -> Result<Expr> {
        match self.wins.last() {
            Some(w) if w.allowed => {}
            _ => return Err(Error::Sql(format!("misuse of window function {name}()"))),
        }
        // OVER w / OVER (w ORDER BY ...): build on a named window.
        let spec = match &spec.base {
            None => spec.clone(),
            Some(base) => {
                let named = self
                    .wins
                    .last()
                    .unwrap()
                    .named
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(base))
                    .map(|(_, s)| s.clone())
                    .ok_or_else(|| Error::Sql(format!("no such window: {base}")))?;
                ast::WindowSpec {
                    base: None,
                    partition: named.partition,
                    order: if spec.order.is_empty() {
                        named.order
                    } else {
                        spec.order.clone()
                    },
                    frame: spec.frame.clone().or(named.frame),
                }
            }
        };
        let n = args.len();
        let func = match (name, n) {
            ("row_number", 0) => WinFunc::RowNumber,
            ("rank", 0) => WinFunc::Rank,
            ("dense_rank", 0) => WinFunc::DenseRank,
            ("percent_rank", 0) => WinFunc::PercentRank,
            ("cume_dist", 0) => WinFunc::CumeDist,
            ("ntile", 1) => WinFunc::Ntile,
            ("lag", 1..=3) => WinFunc::Lag,
            ("lead", 1..=3) => WinFunc::Lead,
            ("first_value", 1) => WinFunc::FirstValue,
            ("last_value", 1) => WinFunc::LastValue,
            ("nth_value", 2) => WinFunc::NthValue,
            _ => match lookup_agg(name, n, star) {
                Some(f) => WinFunc::Agg(f),
                None if matches!(lookup_scalar(name, n), Ok(Some(_))) => {
                    return Err(Error::Sql(format!(
                        "{name}() may not be used as a window function"
                    )))
                }
                None => return Err(Error::Sql(format!("no such function: {name}"))),
            },
        };
        if distinct && !matches!(func, WinFunc::Agg(_)) {
            return Err(Error::Sql(format!(
                "DISTINCT is not supported for window function {name}()"
            )));
        }
        // No window functions inside a window function's own parts.
        self.wins.last_mut().unwrap().allowed = false;
        let bound = (|| -> Result<WindowCall> {
            let args: Vec<Expr> = args
                .iter()
                .map(|a| self.bind_expr(a))
                .collect::<Result<_>>()?;
            let filter = filter.map(|f| self.bind_expr(f)).transpose()?;
            let mut partition = Vec::new();
            for p in &spec.partition {
                let e = self.bind_expr(p)?;
                let c = collation(&e).map_or(Collation::Binary, |c| c.0);
                partition.push((e, c));
            }
            let mut order = Vec::new();
            for t in &spec.order {
                let e = self.bind_expr(&t.expr)?;
                let c = collation(&e).map_or(Collation::Binary, |c| c.0);
                order.push((e, t.desc, t.nulls_first.unwrap_or(!t.desc), c));
            }
            let mut bound_of = |b: &ast::FrameBound| -> Result<WinBound> {
                Ok(match b {
                    ast::FrameBound::UnboundedPreceding => WinBound::UnboundedPreceding,
                    ast::FrameBound::Preceding(e) => WinBound::Preceding(self.bind_expr(e)?),
                    ast::FrameBound::CurrentRow => WinBound::CurrentRow,
                    ast::FrameBound::Following(e) => WinBound::Following(self.bind_expr(e)?),
                    ast::FrameBound::UnboundedFollowing => WinBound::UnboundedFollowing,
                })
            };
            let frame = match &spec.frame {
                None => WinFrame {
                    units: WinUnits::Range,
                    start: WinBound::UnboundedPreceding,
                    end: WinBound::CurrentRow,
                    exclude: ast::Exclude::NoOthers,
                },
                Some(f) => WinFrame {
                    units: match f.units {
                        ast::FrameUnits::Rows => WinUnits::Rows,
                        ast::FrameUnits::Range => WinUnits::Range,
                        ast::FrameUnits::Groups => WinUnits::Groups,
                    },
                    start: bound_of(&f.start)?,
                    end: bound_of(&f.end)?,
                    exclude: f.exclude,
                },
            };
            let has_offset =
                |b: &WinBound| matches!(b, WinBound::Preceding(_) | WinBound::Following(_));
            if frame.units == WinUnits::Range
                && (has_offset(&frame.start) || has_offset(&frame.end))
                && order.len() != 1
            {
                return Err(Error::Sql(
                    "RANGE with offset PRECEDING/FOLLOWING requires one ORDER BY expression".into(),
                ));
            }
            if matches!(frame.start, WinBound::UnboundedFollowing)
                || matches!(frame.end, WinBound::UnboundedPreceding)
            {
                return Err(Error::Sql("unsupported frame specification".into()));
            }
            let coll = args
                .first()
                .and_then(collation)
                .map_or(Collation::Binary, |c| c.0);
            Ok(WindowCall {
                func,
                args,
                distinct,
                filter,
                coll,
                partition,
                order,
                frame,
            })
        })();
        let w = self.wins.last_mut().unwrap();
        w.allowed = true;
        let call = bound?;
        w.calls.push(call);
        Ok(Expr::Window(w.calls.len() - 1))
    }

    fn bind_function(
        &mut self,
        name: &str,
        args: &[ast::Expr],
        distinct: bool,
        star: bool,
        filter: Option<&ast::Expr>,
    ) -> Result<Expr> {
        if name == "raise" && TRIGGER_ROWS.with(|r| r.borrow().is_empty()) {
            return Err(Error::Sql(
                "RAISE() may only be used within a trigger-program".into(),
            ));
        }
        // SQLite wants a floating-point literal from 0.0 to 1.0 here.
        if name == "likelihood" && args.len() == 2 {
            let ok =
                matches!(&args[1], ast::Expr::Literal(Value::Real(r)) if (0.0..=1.0).contains(r));
            if !ok {
                return Err(Error::Sql(
                    "second argument to likelihood() must be a constant between 0.0 and 1.0".into(),
                ));
            }
        }
        // A JSON value handed straight from one JSON function to a JSON
        // builder nests as JSON (SQLite's JSON "subtype").
        let wrapped: Vec<ast::Expr>;
        let args = if matches!(
            name,
            "json_array"
                | "json_object"
                | "json_group_array"
                | "json_group_object"
                | "json_quote"
                | "json_set"
                | "json_insert"
                | "json_replace"
                | "json_patch"
        ) {
            wrapped = args.iter().map(json_arg).collect();
            &wrapped[..]
        } else {
            args
        };
        if let Some(func) = lookup_agg(name, args.len(), star) {
            if star && name != "count" {
                return Err(Error::Sql(format!(
                    "wrong number of arguments to function {name}()"
                )));
            }
            match self.aggs.last() {
                Some(f) if f.allowed => {}
                _ => return Err(Error::Sql(format!("misuse of aggregate function {name}()"))),
            }
            self.aggs.last_mut().unwrap().allowed = false;
            let bound: Result<Vec<Expr>> = args.iter().map(|a| self.bind_expr(a)).collect();
            let filter = filter.map(|f| self.bind_expr(f));
            self.aggs.last_mut().unwrap().allowed = true;
            let bound = bound?;
            let filter = filter.transpose()?;
            if distinct && bound.len() != 1 {
                return Err(Error::Sql(
                    "DISTINCT aggregates must have exactly one argument".into(),
                ));
            }
            let coll = bound
                .first()
                .and_then(collation)
                .map_or(Collation::Binary, |c| c.0);
            let frame = self.aggs.last_mut().unwrap();
            frame.calls.push(AggCall {
                func,
                args: bound,
                distinct,
                filter,
                coll,
            });
            return Ok(Expr::Agg {
                slot: frame.slot,
                idx: frame.calls.len() - 1,
            });
        }
        if star {
            return Err(Error::Sql(format!(
                "wrong number of arguments to function {name}()"
            )));
        }
        match lookup_scalar(name, args.len())? {
            Some(f) => {
                if distinct {
                    return Err(Error::Sql(format!(
                        "DISTINCT is not supported for function {name}()"
                    )));
                }
                if filter.is_some() {
                    return Err(Error::Sql(
                        "FILTER may not be used with non-aggregate functions".into(),
                    ));
                }
                let bound = args
                    .iter()
                    .map(|a| self.bind_expr(a))
                    .collect::<Result<Vec<_>>>()?;
                // min(), max() and nullif() compare with the collation of
                // their first argument that has one (sqlite3GetFuncCollSeq).
                let f = if bound.len() >= 2 && matches!(name, "min" | "max" | "nullif") {
                    bound
                        .iter()
                        .find_map(collation)
                        .and_then(|(c, _)| crate::func::collated_scalar(name, c))
                        .unwrap_or(f)
                } else {
                    f
                };
                Ok(Expr::Func {
                    name: intern(name),
                    f,
                    args: bound,
                })
            }
            None => Err(Error::Sql(format!("no such function: {name}"))),
        }
    }

    // ------------------------------------------------------------ join planning

    fn constraints(&self, conj: &Expr, cursor: usize, out: &mut Vec<Constraint>) {
        let reads = |e: &Expr| {
            let mut r = Vec::new();
            refs(e, &mut r);
            r.contains(&cursor)
        };
        match conj {
            Expr::Cmp {
                op,
                l,
                r,
                aff,
                coll,
            } if matches!(
                op,
                BinaryOp::Eq | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
            ) =>
            {
                if let Some((cur, col)) = col_ref(l) {
                    if *cur == cursor && !reads(r) {
                        out.push(Constraint {
                            col: *col,
                            op: *op,
                            rhs: KeyExpr::One((**r).clone()),
                            aff: *aff,
                            coll: *coll,
                        });
                    }
                }
                if let Some((cur, col)) = col_ref(r) {
                    if *cur == cursor && !reads(l) {
                        let flipped = match op {
                            BinaryOp::Lt => BinaryOp::Gt,
                            BinaryOp::Le => BinaryOp::Ge,
                            BinaryOp::Gt => BinaryOp::Lt,
                            BinaryOp::Ge => BinaryOp::Le,
                            o => *o,
                        };
                        out.push(Constraint {
                            col: *col,
                            op: flipped,
                            rhs: KeyExpr::One((**l).clone()),
                            aff: *aff,
                            coll: *coll,
                        });
                    }
                }
            }
            Expr::Between {
                e,
                lo,
                hi,
                negated: false,
                lo_cmp,
                hi_cmp,
            } => {
                if let Some((cur, col)) = col_ref(e) {
                    if *cur == cursor {
                        if !reads(lo) {
                            out.push(Constraint {
                                col: *col,
                                op: BinaryOp::Ge,
                                rhs: KeyExpr::One((**lo).clone()),
                                aff: lo_cmp.0,
                                coll: lo_cmp.1,
                            });
                        }
                        if !reads(hi) {
                            out.push(Constraint {
                                col: *col,
                                op: BinaryOp::Le,
                                rhs: KeyExpr::One((**hi).clone()),
                                aff: hi_cmp.0,
                                coll: hi_cmp.1,
                            });
                        }
                    }
                }
            }
            Expr::InList {
                e,
                list,
                negated: false,
                aff,
                coll,
            } if !list.is_empty() => {
                if let Some((cur, col)) = col_ref(e) {
                    if *cur == cursor && !list.iter().any(reads) {
                        out.push(Constraint {
                            col: *col,
                            op: BinaryOp::Eq,
                            rhs: if list.len() == 1 {
                                KeyExpr::One(list[0].clone())
                            } else {
                                KeyExpr::List(list.clone())
                            },
                            aff: *aff,
                            coll: *coll,
                        });
                    }
                }
            }
            Expr::InSub {
                e,
                sub,
                negated: false,
                aff,
                coll,
            } if sub.query.cols.len() == 1 => {
                if let Some((cur, col)) = col_ref(e) {
                    if *cur == cursor && !sub.outer_refs.contains(&cursor) {
                        out.push(Constraint {
                            col: *col,
                            op: BinaryOp::Eq,
                            rhs: KeyExpr::Sub(sub.clone()),
                            aff: *aff,
                            coll: *coll,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    /// Choose the cheapest way to reach `item` given which other items are
    /// already bound by outer loops. Returns the estimated number of rows
    /// visited per outer row and the access.
    fn best_access(
        &self,
        item: &Item,
        idx: usize,
        placed: &[bool],
        conjs: &[Conj],
    ) -> (f64, Option<Access>, Option<HashProbe>) {
        let mut cons = Vec::new();
        let mut terms: Vec<&Expr> = Vec::new();
        let mut filtered = false;
        for c in conjs {
            let mine = if item.left_join {
                c.left_on == Some(idx)
            } else {
                c.left_on.is_none()
            };
            if !mine || !c.items.contains(&idx) || !c.items.iter().all(|i| *i == idx || placed[*i])
            {
                continue;
            }
            if c.items.len() == 1 {
                filtered = true;
            }
            self.constraints(&c.expr, item.cursor, &mut cons);
            terms.push(&c.expr);
        }
        let varies = |e: &Expr| {
            let mut r = Vec::new();
            refs(e, &mut r);
            !r.is_empty()
        };
        let hash_probe = |cons: &[Constraint], ok: &dyn Fn(usize) -> bool| -> Option<HashProbe> {
            let mut h = HashProbe {
                cols: Vec::new(),
                probes: Vec::new(),
                cmps: Vec::new(),
            };
            for c in cons {
                let Some(rhs) = c.one() else { continue };
                if c.op == BinaryOp::Eq && ok(c.col) && varies(rhs) && !h.cols.contains(&c.col) {
                    h.cols.push(c.col);
                    h.probes.push(rhs.clone());
                    h.cmps.push((c.aff, c.coll));
                }
            }
            if h.cols.is_empty() {
                None
            } else {
                Some(h)
            }
        };
        // How many lookups an equality key costs.
        let fanout = |k: &KeyExpr| match k {
            KeyExpr::One(_) | KeyExpr::Null => 1.0,
            KeyExpr::List(l) => l.len() as f64,
            KeyExpr::Sub(_) => 10.0,
        };
        let table = match &item.kind {
            ItemKind::Sub { .. } => {
                let n = 100.0;
                return match hash_probe(&cons, &|_| true) {
                    Some(h) => (n / 10.0, None, Some(h)),
                    None => (if filtered { n / 4.0 } else { n }, None, None),
                };
            }
            ItemKind::Table(t) => t,
        };
        let n = (table.row_estimate() as f64).max(1.0);
        let mut best: (f64, Access) = (if filtered { (n / 4.0).max(1.0) } else { n }, Access::Scan);
        let rowid_slot = table.columns.len();
        let is_rowid =
            |col: usize| !table.without_rowid && (col == rowid_slot || Some(col) == table.ipk);
        let rowid_ok = |c: &Constraint| is_rowid(c.col) && c.aff != Affinity::Text;
        // rowid = ? / rowid IN (...)
        if let Some(c) = cons
            .iter()
            .filter(|c| c.op == BinaryOp::Eq && rowid_ok(c))
            .min_by(|a, b| fanout(&a.rhs).total_cmp(&fanout(&b.rhs)))
        {
            let est = fanout(&c.rhs);
            if c.rhs.is_one() {
                return (1.0, Some(Access::Rowid(c.rhs.clone())), None);
            }
            best = (est, Access::Rowid(c.rhs.clone()));
        }
        let used = &self.used[item.cursor];
        let covers = |index: &Index| {
            used.iter()
                .enumerate()
                .all(|(col, u)| !u || is_rowid(col) || index.holds(col))
        };
        // Indexes, including a WITHOUT ROWID table's primary key.
        let allowed = |i: &Index| match &item.indexed {
            ast::Indexed::Any => true,
            ast::Indexed::No => false,
            ast::Indexed::By(name) => i.name.eq_ignore_ascii_case(name),
        };
        let candidates = table
            .pk_index
            .iter()
            .filter(|_| item.indexed != ast::Indexed::No)
            .chain(table.indexes.iter().filter(|i| allowed(i)))
            .filter(|i| !i.cols.is_empty())
            .filter(|i| i.usable || item.special.iter().any(|s| Rc::ptr_eq(&s.index, i)));
        for index in candidates {
            // An expression or partial index: its WHERE must be implied by
            // the query's terms, and its expression keys are matched
            // against the query's expressions.
            let sp = item.special.iter().find(|s| Rc::ptr_eq(&s.index, index));
            let mut extra = Vec::new();
            if let Some(sp) = sp {
                if !sp.terms.iter().all(|t| implied(t, &terms)) {
                    continue;
                }
                for (k, key) in sp.keys.iter().enumerate() {
                    let Some(key) = key else { continue };
                    for e in &terms {
                        if let Some(swapped) = swap_key(e, key, item.cursor, EXPR_KEY + k) {
                            self.constraints(&swapped, item.cursor, &mut extra);
                        }
                    }
                }
            }
            let key_expr = |k: usize| sp.and_then(|s| s.keys.get(k)).and_then(Option::as_ref);
            let fits = |c: &Constraint, k: usize| {
                let ic = &index.cols[k];
                let (col, col_aff) = match key_expr(k) {
                    Some(e) => (EXPR_KEY + k, affinity(e)),
                    None => (ic.col, table.columns[ic.col].affinity),
                };
                let aff_ok = match c.aff {
                    Affinity::Blob => true,
                    Affinity::Text => col_aff == Affinity::Text,
                    _ => col_aff.is_numeric(),
                };
                c.col == col && c.coll == ic.collation && aff_ok
            };
            let cons: Vec<&Constraint> = cons.iter().chain(extra.iter()).collect();
            let mut eq: Vec<(KeyExpr, Affinity)> = Vec::new();
            let mut lookups = 1.0;
            for k in 0..index.cols.len() {
                let found = cons
                    .iter()
                    .filter(|c| c.op == BinaryOp::Eq && fits(c, k))
                    .min_by(|a, b| fanout(&a.rhs).total_cmp(&fanout(&b.rhs)));
                match found {
                    Some(c) => {
                        lookups *= fanout(&c.rhs);
                        eq.push((c.rhs.clone(), c.aff));
                    }
                    None => break,
                }
            }
            let (mut lo, mut hi) = (None, None);
            if eq.len() < index.cols.len() {
                let k = eq.len();
                for c in cons.iter().filter(|c| fits(c, k)) {
                    let Some(rhs) = c.one() else { continue };
                    match c.op {
                        BinaryOp::Gt | BinaryOp::Ge if lo.is_none() => {
                            lo = Some((rhs.clone(), c.aff, c.op == BinaryOp::Ge))
                        }
                        BinaryOp::Lt | BinaryOp::Le if hi.is_none() => {
                            hi = Some((rhs.clone(), c.aff, c.op == BinaryOp::Le))
                        }
                        _ => {}
                    }
                }
            }
            if eq.is_empty() && lo.is_none() && hi.is_none() {
                continue;
            }
            // Without statistics, SQLite assumes an equality on the first
            // index column leaves about 10 rows, each further equality
            // halves that, and each range bound keeps a quarter. We use
            // the same rules so plans agree with SQLite's.
            let est = if index.unique && eq.len() == index.cols.len() {
                lookups
            } else {
                let mut e = if eq.is_empty() {
                    n
                } else {
                    (10.0 / 2f64.powi(eq.len() as i32 - 1)).min(n)
                };
                if lo.is_some() {
                    e /= 4.0;
                }
                if hi.is_some() {
                    e /= 4.0;
                }
                (e * lookups).max(1.0)
            };
            let plain = sp.is_none_or(|s| s.keys.iter().all(Option::is_none));
            let covering = plain && (index.primary || covers(index));
            // A lookup through a non-covering index also reads the table.
            let est = if covering { est } else { est * 1.01 };
            // SQLite searches an index rather than scanning the table even
            // when the estimates tie (a filtered scan still reads every
            // row; the extra table lookups do not change that).
            let better =
                est < best.0 || (matches!(best.1, Access::Scan) && est <= best.0 * 1.01 && n > 1.0);
            if better {
                best = (
                    est,
                    Access::Index(IndexAccess {
                        index: index.clone(),
                        eq,
                        lo,
                        hi,
                        covering,
                    }),
                );
            }
        }
        // rowid range
        let lo = cons
            .iter()
            .filter(|c| matches!(c.op, BinaryOp::Gt | BinaryOp::Ge) && rowid_ok(c))
            .find_map(|c| c.one().map(|e| (e.clone(), c.op == BinaryOp::Ge)));
        let hi = cons
            .iter()
            .filter(|c| matches!(c.op, BinaryOp::Lt | BinaryOp::Le) && rowid_ok(c))
            .find_map(|c| c.one().map(|e| (e.clone(), c.op == BinaryOp::Le)));
        if lo.is_some() || hi.is_some() {
            let est = (n / if lo.is_some() && hi.is_some() {
                16.0
            } else {
                4.0
            })
            .max(1.0);
            if est <= best.0 {
                best = (est, Access::RowidRange { lo, hi });
            }
        }
        // Transient hash index.
        if let Some(h) = hash_probe(&cons, &|col| !is_rowid(col)) {
            let est = (n / 10.0).max(1.0) * 1.01;
            if est < best.0 {
                best = (est, Access::Hash(h));
            }
        }
        // A partial index whose WHERE the query implies holds fewer rows
        // than the table (SQLite assumes half), so SQLite scans it rather
        // than the table; the newest such index wins a tie.
        if matches!(best.1, Access::Scan) && item.indexed == ast::Indexed::Any {
            let partial = item
                .special
                .iter()
                .rev()
                .find(|s| !s.terms.is_empty() && s.terms.iter().all(|t| implied(t, &terms)));
            if let Some(sp) = partial {
                best.1 = Access::Index(IndexAccess {
                    index: sp.index.clone(),
                    eq: Vec::new(),
                    lo: None,
                    hi: None,
                    covering: false,
                });
            }
        }
        // A full scan reads fewer pages through a covering index, which is
        // narrower than the table (SQLite does the same).
        if matches!(best.1, Access::Scan) && !table.without_rowid {
            let narrowest = table
                .indexes
                .iter()
                .filter(|i| allowed(i) && i.usable && !i.cols.is_empty() && covers(i))
                // Only when the index is narrower than the table rows.
                .filter(|i| i.cols.len() < table.columns.len())
                .min_by_key(|i| (i.cols.len(), std::cmp::Reverse(i.root)));
            if let Some(index) = narrowest {
                best.1 = Access::Index(IndexAccess {
                    index: index.clone(),
                    eq: Vec::new(),
                    lo: None,
                    hi: None,
                    covering: true,
                });
            }
        }
        // INDEXED BY: that index, whatever it costs.
        if let ast::Indexed::By(name) = &item.indexed {
            let pinned =
                matches!(&best.1, Access::Index(ix) if ix.index.name.eq_ignore_ascii_case(name));
            if !pinned {
                if let Some(index) = table
                    .indexes
                    .iter()
                    .find(|i| i.name.eq_ignore_ascii_case(name))
                {
                    best.1 = Access::Index(IndexAccess {
                        index: index.clone(),
                        eq: Vec::new(),
                        lo: None,
                        hi: None,
                        covering: covers(index),
                    });
                }
            }
        }
        (best.0, Some(best.1), None)
    }

    /// Can the first source produce rows already sorted by `keys`? If so,
    /// set it up to (choosing an index scan or a backwards scan) and
    /// return true. Only the outermost loop matters: inner loops run once
    /// per outer row, so they never reorder it.
    fn deliver_order(
        &self,
        sources: &mut [Source],
        keys: &[OrderKey],
        exprs: &[Expr],
        allow_reverse: bool,
    ) -> bool {
        let Some(first) = sources.first_mut() else {
            return false;
        };
        let cursor = first.cursor;
        let SourceKind::Table { table, access } = &mut first.kind else {
            return false;
        };
        let table = table.clone();
        let rowid_slot = table.columns.len();
        let norm = |col: usize| {
            if !table.without_rowid && Some(col) == table.ipk {
                rowid_slot
            } else {
                col
            }
        };
        // Columns fixed to a single value by WHERE (col = constant).
        let mut cons = Vec::new();
        for f in &first.filters {
            self.constraints(f, cursor, &mut cons);
        }
        let fixed: Vec<usize> = cons
            .iter()
            .filter(|c| c.op == BinaryOp::Eq && c.rhs.is_one())
            .map(|c| norm(c.col))
            .collect();
        // Expression index keys stand for columns numbered from EXPR_KEY,
        // one number per distinct expression.
        let specials: &[SpecialIndex] = self.specials.get(&cursor).map_or(&[], |v| v.as_slice());
        let all_keys: Vec<&Expr> = specials
            .iter()
            .flat_map(|s| s.keys.iter().flatten())
            .collect();
        let key_id = |e: &Expr| {
            all_keys
                .iter()
                .position(|k| same_expr(k, e))
                .map(|j| EXPR_KEY + j)
        };
        let special_of = |ix: &Index| specials.iter().find(|s| std::ptr::eq(s.index.as_ref(), ix));
        // The keys that still need ordering, as (column, desc, collation).
        let mut want = Vec::new();
        for (k, e) in keys.iter().zip(exprs) {
            let col = match col_ref(e) {
                Some((cur, col)) if *cur == cursor => *col,
                Some(_) => return false,
                None => match key_id(e) {
                    Some(id) => id,
                    None => return false,
                },
            };
            if k.nulls_first == k.desc {
                return false;
            }
            let col = norm(col);
            if fixed.contains(&col) {
                continue;
            }
            want.push((col, k.desc, k.coll));
        }
        let rowid_order = || {
            if table.without_rowid {
                None
            } else {
                Some(vec![(rowid_slot, false, Collation::Binary)])
            }
        };
        let index_order = |ix: &Index, from: usize| -> Vec<(usize, bool, Collation)> {
            let sp = special_of(ix);
            let mut v: Vec<(usize, bool, Collation)> = ix
                .cols
                .iter()
                .enumerate()
                .skip(from)
                .map(|(i, c)| {
                    let id = match sp.and_then(|s| s.keys.get(i)).and_then(Option::as_ref) {
                        Some(key) => key_id(key).unwrap_or(usize::MAX),
                        None => norm(c.col),
                    };
                    (id, c.desc, c.collation)
                })
                .collect();
            if table.without_rowid {
                let pk = table.pk_index.as_ref().unwrap();
                for c in &ix.extra {
                    if let Some(p) = pk.cols.iter().find(|p| p.col == *c) {
                        v.push((*c, p.desc, p.collation));
                    }
                }
            } else {
                v.push((rowid_slot, false, Collation::Binary));
            }
            v
        };
        // Does `have` (the order a scan delivers) satisfy `want`, and
        // backwards or forwards?
        let matches = |have: &[(usize, bool, Collation)]| -> Option<bool> {
            let mut rev = None;
            let mut h = have.iter().filter(|(c, _, _)| !fixed.contains(c));
            for (col, desc, coll) in &want {
                let (hc, hdesc, hcoll) = h.next()?;
                let numeric = *col == rowid_slot;
                if hc != col || (!numeric && hcoll != coll) {
                    return None;
                }
                let r = desc != hdesc;
                if *rev.get_or_insert(r) != r {
                    return None;
                }
            }
            let rev = rev.unwrap_or(false);
            if rev && !allow_reverse {
                return None;
            }
            Some(rev)
        };
        if want.is_empty() {
            return true;
        }
        // A full scan of a partial index was chosen only because it reads
        // fewer rows; SQLite prefers the table scan when that already
        // gives the ORDER BY.
        if let Access::Index(ix) = access {
            let partial_scan =
                ix.eq.is_empty() && ix.lo.is_none() && ix.hi.is_none() && ix.index.where_.is_some();
            let table_order = if table.without_rowid {
                Some(index_order(table.pk_index.as_ref().unwrap(), 0))
            } else {
                rowid_order()
            };
            if partial_scan {
                if let Some(rev) = table_order.as_deref().and_then(matches) {
                    *access = Access::Scan;
                    first.reverse = rev;
                    return true;
                }
            }
        }
        let have = match access {
            Access::Scan => {
                if table.without_rowid {
                    Some(index_order(table.pk_index.as_ref().unwrap(), 0))
                } else {
                    rowid_order()
                }
            }
            Access::RowidRange { .. } => rowid_order(),
            Access::Index(ix) => {
                let from = ix
                    .eq
                    .iter()
                    .position(|(k, _)| !k.is_one())
                    .unwrap_or(ix.eq.len());
                // IN lists are walked in key order (all combinations, in
                // lexicographic order), and the columns before the first
                // one are fixed by equality.
                Some(index_order(&ix.index, from))
            }
            Access::Rowid(_) | Access::Hash(_) => None,
        };
        if let Some(rev) = have.as_deref().and_then(matches) {
            first.reverse = rev;
            return true;
        }
        // A full scan can switch to walking an index in order.
        let free = matches!(self.indexed.get(&cursor), None | Some(ast::Indexed::Any));
        if matches!(access, Access::Scan) && free {
            let used = &self.used[cursor];
            let filters: Vec<&Expr> = first.filters.iter().collect();
            // Expression and partial indexes qualify when the query
            // implies a partial index's WHERE.
            let ok = |i: &Index| match special_of(i) {
                Some(s) => s.terms.iter().all(|t| implied(t, &filters)),
                None => i.usable,
            };
            for ix in table.indexes.iter().filter(|i| !i.cols.is_empty() && ok(i)) {
                if let Some(rev) = matches(&index_order(ix, 0)) {
                    let plain = special_of(ix).is_none_or(|s| s.keys.iter().all(Option::is_none));
                    let covering = plain
                        && used
                            .iter()
                            .enumerate()
                            .all(|(c, u)| !u || norm(c) == rowid_slot || ix.holds(c));
                    *access = Access::Index(IndexAccess {
                        index: ix.clone(),
                        eq: Vec::new(),
                        lo: None,
                        hi: None,
                        covering,
                    });
                    first.reverse = rev;
                    return true;
                }
            }
        }
        false
    }

    fn plan_joins(
        &mut self,
        items: Vec<Item>,
        mut bound: Vec<(Expr, Option<usize>)>,
    ) -> Result<(Vec<Source>, Vec<Expr>)> {
        propagate_constants(&mut bound);
        let local: HashMap<usize, usize> = items
            .iter()
            .enumerate()
            .map(|(i, it)| (it.cursor, i))
            .collect();
        let mut conjs: Vec<Conj> = bound
            .into_iter()
            .map(|(expr, left_on)| {
                let mut r = Vec::new();
                refs(&expr, &mut r);
                let mut its: Vec<usize> = r.iter().filter_map(|c| local.get(c).copied()).collect();
                its.sort_unstable();
                its.dedup();
                Conj {
                    expr,
                    left_on,
                    items: its,
                }
            })
            .collect();

        let n = items.len();
        let mut placed = vec![false; n];
        let mut order: Vec<(usize, Option<Access>, Option<HashProbe>)> = Vec::new();
        let reorder = n > 1 && !items.iter().any(|i| i.left_join);
        for step in 0..n {
            let candidates: Vec<usize> = if reorder {
                (0..n)
                    .filter(|i| {
                        !placed[*i]
                            && items[*i]
                                .deps
                                .iter()
                                .all(|c| local.get(c).is_none_or(|j| placed[*j]))
                    })
                    .collect()
            } else {
                vec![step]
            };
            let mut scored: Vec<(f64, usize, Option<Access>, Option<HashProbe>)> = candidates
                .iter()
                .map(|&i| {
                    let (est, access, hash) = self.best_access(&items[i], i, &placed, &conjs);
                    (est, i, access, hash)
                })
                .collect();
            let min = scored.iter().map(|c| c.0).fold(f64::INFINITY, f64::min);
            // Among candidates that tie for the cheapest first step, prefer
            // one after which the next table can use a real index rather
            // than an automatic one (SQLite counts building that index).
            let tied: Vec<usize> = (0..scored.len()).filter(|k| scored[*k].0 == min).collect();
            let mut pick = tied[0];
            if reorder && tied.len() > 1 && candidates.len() > 1 {
                let needs_auto = |me: &mut Self, placed: &mut Vec<bool>, i: usize| -> bool {
                    placed[i] = true;
                    let next = candidates
                        .iter()
                        .filter(|j| **j != i)
                        .filter(|j| {
                            items[**j]
                                .deps
                                .iter()
                                .all(|c| local.get(c).is_none_or(|k| placed[*k]))
                        })
                        .map(|j| me.best_access(&items[*j], *j, placed, &conjs))
                        .min_by(|a, b| a.0.total_cmp(&b.0));
                    placed[i] = false;
                    next.is_some_and(|n| n.2.is_some() || matches!(n.1, Some(Access::Hash(_))))
                };
                if needs_auto(self, &mut placed, scored[pick].1) {
                    if let Some(k) = tied[1..]
                        .iter()
                        .copied()
                        .find(|k| !needs_auto(self, &mut placed, scored[*k].1))
                    {
                        pick = k;
                    }
                }
            }
            let (_, i, access, hash) = scored.swap_remove(pick);
            placed[i] = true;
            order.push((i, access, hash));
        }

        let mut position = vec![0usize; n];
        for (pos, (i, _, _)) in order.iter().enumerate() {
            position[*i] = pos;
        }
        let mut filters: Vec<Vec<Expr>> = (0..n).map(|_| Vec::new()).collect();
        let mut on_filters: Vec<Vec<Expr>> = (0..n).map(|_| Vec::new()).collect();
        let mut const_filters = Vec::new();
        for c in conjs.drain(..) {
            let level = c.items.iter().map(|i| position[*i]).max();
            match (c.left_on, level) {
                (Some(owner), _) => {
                    if level.is_some_and(|l| l > position[owner]) {
                        return Err(Error::Sql(
                            "ON clause references tables to its right".into(),
                        ));
                    }
                    on_filters[position[owner]].push(c.expr);
                }
                (None, Some(l)) => filters[l].push(c.expr),
                (None, None) => const_filters.push(c.expr),
            }
        }
        let mut items: Vec<Option<Item>> = items.into_iter().map(Some).collect();
        let mut sources = Vec::new();
        for (pos, (i, access, hash)) in order.into_iter().enumerate() {
            let item = items[i].take().unwrap();
            let kind = match item.kind {
                ItemKind::Table(table) => SourceKind::Table {
                    table,
                    access: access.unwrap_or(Access::Scan),
                },
                ItemKind::Sub { query, correlated } => SourceKind::Subquery {
                    query,
                    correlated,
                    hash,
                },
            };
            sources.push(Source {
                cursor: item.cursor,
                name: item.name,
                kind,
                left_join: item.left_join,
                reverse: false,
                on_filters: std::mem::take(&mut on_filters[pos]),
                filters: std::mem::take(&mut filters[pos]),
                ncols: item.ncols,
            });
        }
        Ok((sources, const_filters))
    }
}

fn parse_collation(name: &str) -> Result<Collation> {
    Collation::from_name(name)
        .ok_or_else(|| Error::Sql(format!("no such collation sequence: {name}")))
}

/// Function names live for the whole program; map a name to the static
/// string in the function table so plans do not own strings.
/// WHERE-clause constant propagation, as SQLite does: from `a = 5` and
/// `b = a` derive `b = 5`, so the planner can start a join from `b`'s
/// table. Only when the derived term is truly implied: every comparison is
/// an equality under BINARY collation and the same affinity, which the
/// columns share, so equality is transitive. The derived term is an extra
/// filter; the original terms are still checked.
fn propagate_constants(bound: &mut Vec<(Expr, Option<usize>)>) {
    // Columns of one class compare the same way as the comparison does.
    let class = |a: Affinity| match a {
        Affinity::Text => 1,
        Affinity::Blob => 2,
        _ => 0,
    };
    let col_of = |e: &Expr| match e {
        Expr::Col { cur, col, aff, .. } => Some((*cur, *col, *aff)),
        _ => None,
    };
    let mut consts: Vec<((usize, usize), Value, Affinity)> = Vec::new();
    for (e, left_on) in bound.iter() {
        if left_on.is_some() {
            continue;
        }
        if let Expr::Cmp {
            op: BinaryOp::Eq,
            l,
            r,
            aff,
            coll: Collation::Binary,
        } = e
        {
            let pair = match (col_of(l), r.as_ref(), col_of(r), l.as_ref()) {
                (Some(c), Expr::Lit(v), _, _) | (_, _, Some(c), Expr::Lit(v)) => Some((c, v)),
                _ => None,
            };
            if let Some(((cur, col, caff), v)) = pair {
                if class(caff) == class(*aff) && !v.is_null() {
                    consts.push(((cur, col), v.clone(), *aff));
                }
            }
        }
    }
    if consts.is_empty() {
        return;
    }
    let mut derived = Vec::new();
    for (e, left_on) in bound.iter() {
        if left_on.is_some() {
            continue;
        }
        let Expr::Cmp {
            op: BinaryOp::Eq,
            l,
            r,
            aff,
            coll: Collation::Binary,
        } = e
        else {
            continue;
        };
        let (Some(a), Some(b)) = (col_of(l), col_of(r)) else {
            continue;
        };
        // Two columns of one class compare without conversion (affinity
        // "none") or under that class; either way equality is transitive.
        if class(a.2) != class(b.2) || (*aff != Affinity::Blob && class(*aff) != class(a.2)) {
            continue;
        }
        for (key, v, caff) in &consts {
            if class(*caff) != class(a.2) {
                continue;
            }
            let target = if (a.0, a.1) == *key {
                r
            } else if (b.0, b.1) == *key {
                l
            } else {
                continue;
            };
            derived.push(Expr::Cmp {
                op: BinaryOp::Eq,
                l: target.clone(),
                r: Box::new(Expr::Lit(v.clone())),
                aff: *caff,
                coll: Collation::Binary,
            });
        }
    }
    for d in derived {
        let Expr::Cmp { l, .. } = &d else { continue };
        let known = col_of(l).is_some_and(|c| consts.iter().any(|(k, ..)| *k == (c.0, c.1)));
        if !known {
            bound.push((d, None));
        }
    }
}

/// Wrap a JSON builder's argument if it is itself JSON (see bind_function).
fn json_arg(a: &ast::Expr) -> ast::Expr {
    let ast::Expr::Function { name, .. } = a else {
        return a.clone();
    };
    let tag = match name.as_str() {
        "json" | "json_array" | "json_object" | "json_quote" | "->" | "json_group_array"
        | "json_group_object" | "json_set" | "json_insert" | "json_replace" | "json_remove"
        | "json_patch" => "json_sub",
        "json_extract" => "json_sub_container",
        _ => return a.clone(),
    };
    ast::Expr::Function {
        name: tag.into(),
        args: vec![a.clone()],
        distinct: false,
        star: false,
        filter: None,
        over: None,
    }
}

fn intern(name: &str) -> &'static str {
    const NAMES: &[&str] = &[
        "raise",
        "json",
        "json_valid",
        "json_error_position",
        "json_type",
        "json_extract",
        "json_array",
        "json_object",
        "json_array_length",
        "json_quote",
        "json_set",
        "json_insert",
        "json_replace",
        "json_remove",
        "json_patch",
        "->",
        "->>",
        "json_sub",
        "json_sub_container",
        "abs",
        "coalesce",
        "ifnull",
        "nullif",
        "iif",
        "if",
        "length",
        "octet_length",
        "lower",
        "upper",
        "substr",
        "substring",
        "trim",
        "ltrim",
        "rtrim",
        "replace",
        "instr",
        "round",
        "typeof",
        "hex",
        "quote",
        "min",
        "max",
        "random",
        "zeroblob",
        "char",
        "unicode",
        "like",
        "glob",
        "printf",
        "format",
        "sign",
        "likely",
        "unlikely",
        "likelihood",
        "concat",
        "concat_ws",
        "sqlite_version",
        "sqlite_source_id",
        "unhex",
    ];
    NAMES
        .iter()
        .find(|n| **n == name)
        .copied()
        .unwrap_or("function")
}

/// The (cursor, column) a column reference reads: a stored column, or a
/// virtual generated one (which an index on it can serve).
fn col_ref(e: &Expr) -> Option<(&usize, &usize)> {
    match e {
        Expr::Col { cur, col, .. } | Expr::Gen { cur, col, .. } => Some((cur, col)),
        _ => None,
    }
}

fn strip_collate_ref(e: &Expr) -> &Expr {
    match e {
        Expr::Collate(inner, _) => strip_collate_ref(inner),
        other => other,
    }
}

/// Whether two bound expressions are the same expression (the way SQLite
/// matches an index's expressions and WHERE against a query's).
fn same_expr(a: &Expr, b: &Expr) -> bool {
    let both = |x: &[Expr], y: &[Expr]| {
        x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same_expr(p, q))
    };
    match (a, b) {
        (Expr::Lit(x), Expr::Lit(y)) => match (x, y) {
            (Value::Null, Value::Null) => true,
            (Value::Int(p), Value::Int(q)) => p == q,
            (Value::Real(p), Value::Real(q)) => p.to_bits() == q.to_bits(),
            (Value::Text(p), Value::Text(q)) => p == q,
            (Value::Blob(p), Value::Blob(q)) => p == q,
            _ => false,
        },
        (
            Expr::Col {
                cur: c1, col: k1, ..
            },
            Expr::Col {
                cur: c2, col: k2, ..
            },
        )
        | (
            Expr::Gen {
                cur: c1, col: k1, ..
            },
            Expr::Gen {
                cur: c2, col: k2, ..
            },
        ) => c1 == c2 && k1 == k2,
        (Expr::Unary(o1, x), Expr::Unary(o2, y)) => o1 == o2 && same_expr(x, y),
        (Expr::Arith(o1, x1, y1), Expr::Arith(o2, x2, y2)) => {
            o1 == o2 && same_expr(x1, x2) && same_expr(y1, y2)
        }
        (Expr::And(x1, y1), Expr::And(x2, y2)) | (Expr::Or(x1, y1), Expr::Or(x2, y2)) => {
            same_expr(x1, x2) && same_expr(y1, y2)
        }
        (
            Expr::Cmp {
                op: o1,
                l: l1,
                r: r1,
                coll: c1,
                ..
            },
            Expr::Cmp {
                op: o2,
                l: l2,
                r: r2,
                coll: c2,
                ..
            },
        ) => o1 == o2 && c1 == c2 && same_expr(l1, l2) && same_expr(r1, r2),
        (Expr::IsNull(x, n1), Expr::IsNull(y, n2)) => n1 == n2 && same_expr(x, y),
        (
            Expr::Between {
                e: e1,
                lo: lo1,
                hi: hi1,
                negated: n1,
                ..
            },
            Expr::Between {
                e: e2,
                lo: lo2,
                hi: hi2,
                negated: n2,
                ..
            },
        ) => n1 == n2 && same_expr(e1, e2) && same_expr(lo1, lo2) && same_expr(hi1, hi2),
        (
            Expr::InList {
                e: e1,
                list: l1,
                negated: n1,
                ..
            },
            Expr::InList {
                e: e2,
                list: l2,
                negated: n2,
                ..
            },
        ) => n1 == n2 && same_expr(e1, e2) && both(l1, l2),
        (Expr::Cast(x, a1), Expr::Cast(y, a2)) => a1 == a2 && same_expr(x, y),
        (Expr::Collate(x, c1), Expr::Collate(y, c2)) => c1 == c2 && same_expr(x, y),
        (
            Expr::Func {
                name: n1, args: a1, ..
            },
            Expr::Func {
                name: n2, args: a2, ..
            },
        ) => n1 == n2 && n1 != &"function" && both(a1, a2),
        _ => false,
    }
}

/// Whether a partial index's WHERE term is implied by the query's terms:
/// one of them is the same expression, or the term is `x IS NOT NULL` and
/// a query term compares `x` with `=`, `<`, `<=`, `>` or `>=` (which is
/// never true for NULL).
fn implied(term: &Expr, terms: &[&Expr]) -> bool {
    // SQLite also sees `5 = x` as `x = 5` when the right side is a column.
    let commuted = |t: &Expr| match t {
        Expr::Cmp {
            op,
            l,
            r,
            aff,
            coll,
        } if matches!(**r, Expr::Col { .. } | Expr::Gen { .. }) => {
            let op = match op {
                BinaryOp::Lt => BinaryOp::Gt,
                BinaryOp::Le => BinaryOp::Ge,
                BinaryOp::Gt => BinaryOp::Lt,
                BinaryOp::Ge => BinaryOp::Le,
                o => *o,
            };
            Some(Expr::Cmp {
                op,
                l: r.clone(),
                r: l.clone(),
                aff: *aff,
                coll: *coll,
            })
        }
        _ => None,
    };
    if terms
        .iter()
        .any(|t| same_expr(t, term) || commuted(t).is_some_and(|c| same_expr(&c, term)))
    {
        return true;
    }
    match term {
        Expr::Or(l, r) => implied(l, terms) || implied(r, terms),
        Expr::IsNull(x, true) => terms.iter().any(|t| implies_not_null(t, x, false)),
        _ => false,
    }
}

/// SQLite's exprImpliesNotNull: whether `p` being true means `x` is not
/// NULL. `seen_not` is set once inside an operator for which a NULL
/// operand makes the whole expression NULL (so not true).
fn implies_not_null(p: &Expr, x: &Expr, seen_not: bool) -> bool {
    if same_expr(p, x) {
        return !matches!(x, Expr::Lit(Value::Null));
    }
    match p {
        Expr::InList { e, .. } => implies_not_null(e, x, true),
        Expr::InSub { e, .. } => !seen_not && implies_not_null(e, x, true),
        Expr::Between { e, lo, hi, .. } => {
            !seen_not
                && (implies_not_null(lo, x, true)
                    || implies_not_null(hi, x, true)
                    || implies_not_null(e, x, true))
        }
        Expr::Cmp { op, l, r, .. } if !matches!(op, BinaryOp::Is | BinaryOp::IsNot) => {
            implies_not_null(r, x, true) || implies_not_null(l, x, true)
        }
        Expr::Arith(op, l, r) => {
            let strict = !matches!(
                op,
                BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem | BinaryOp::BitAnd
            );
            let seen = seen_not || strict;
            implies_not_null(r, x, seen) || implies_not_null(l, x, seen)
        }
        Expr::Collate(a, _) | Expr::Unary(ast::UnaryOp::Pos | ast::UnaryOp::Neg, a) => {
            implies_not_null(a, x, seen_not)
        }
        Expr::Unary(ast::UnaryOp::Not | ast::UnaryOp::BitNot, a) => implies_not_null(a, x, true),
        _ => false,
    }
}

/// `conj` with an operand that is the index expression `key` replaced by a
/// stand-in column (`col` of `cursor`), so the usual constraint matching
/// applies to it. None when no operand is `key`.
fn swap_key(conj: &Expr, key: &Expr, cursor: usize, col: usize) -> Option<Expr> {
    let stand_in = || {
        Box::new(Expr::Col {
            cur: cursor,
            col,
            aff: affinity(key),
            coll: collation(key).map_or(Collation::Binary, |c| c.0),
        })
    };
    let mut out = conj.clone();
    let hit = match &mut out {
        Expr::Cmp { l, r, .. } => {
            if same_expr(l, key) {
                *l = stand_in();
                true
            } else if same_expr(r, key) {
                *r = stand_in();
                true
            } else {
                false
            }
        }
        Expr::Between { e, .. } | Expr::InList { e, .. } | Expr::InSub { e, .. } => {
            let hit = same_expr(e, key);
            if hit {
                *e = stand_in();
            }
            hit
        }
        _ => false,
    };
    hit.then_some(out)
}

fn contains_agg(e: &Expr) -> bool {
    match e {
        Expr::Agg { .. } | Expr::Window(_) => true,
        Expr::Lit(_)
        | Expr::Typed { .. }
        | Expr::Col { .. }
        | Expr::Subquery(_)
        | Expr::Exists(_) => false,
        Expr::Unary(_, a)
        | Expr::IsNull(a, _)
        | Expr::Cast(a, _)
        | Expr::Gen { e: a, .. }
        | Expr::Collate(a, _) => contains_agg(a),
        Expr::Arith(_, a, b) | Expr::And(a, b) | Expr::Or(a, b) => {
            contains_agg(a) || contains_agg(b)
        }
        Expr::Cmp { l, r, .. } => contains_agg(l) || contains_agg(r),
        Expr::Between { e, lo, hi, .. } => contains_agg(e) || contains_agg(lo) || contains_agg(hi),
        Expr::InList { e, list, .. } => contains_agg(e) || list.iter().any(contains_agg),
        Expr::InSub { e, .. } => contains_agg(e),
        Expr::Like { e, pat, .. } => contains_agg(e) || contains_agg(pat),
        Expr::Case {
            operand,
            whens,
            else_,
        } => {
            operand.as_deref().is_some_and(contains_agg)
                || whens
                    .iter()
                    .any(|w| contains_agg(&w.when) || contains_agg(&w.then))
                || else_.as_deref().is_some_and(contains_agg)
        }
        Expr::Func { args, .. } => args.iter().any(contains_agg),
    }
}

/// Result-column expressions of the left-most SELECT of a compound, used to
/// match ORDER BY terms written as expressions.
fn leftmost_columns(body: &SelectBody) -> Vec<Option<ast::Expr>> {
    match body {
        SelectBody::Core(c) => c
            .columns
            .iter()
            .map(|rc| match rc {
                ResultColumn::Expr { expr, .. } => Some(expr.clone()),
                _ => None,
            })
            .collect(),
        SelectBody::Values(_) => Vec::new(),
        SelectBody::Compound { left, .. } => leftmost_columns(left),
    }
}

/// Can a FROM list be merged into an enclosing query: only plain (inner)
/// joins of tables, views and subqueries.
fn flat_from(items: &[FromItem]) -> bool {
    items.iter().all(|i| {
        i.join == JoinKind::Inner
            && match &i.source {
                TableSource::Nested(n) => flat_from(n),
                _ => true,
            }
    })
}

/// Does the FROM clause of `sel` (at any depth of compound) name `table`?
fn select_mentions(sel: &ast::Select, table: &str) -> bool {
    fn body(b: &SelectBody, t: &str) -> bool {
        match b {
            SelectBody::Core(c) => from(&c.from, t),
            SelectBody::Values(_) => false,
            SelectBody::Compound { left, right, .. } => body(left, t) || body(right, t),
        }
    }
    fn from(items: &[FromItem], t: &str) -> bool {
        items.iter().any(|i| match &i.source {
            TableSource::Table { name, .. } => name.eq_ignore_ascii_case(t),
            TableSource::Subquery(s) => body(&s.body, t),
            TableSource::Nested(n) => from(n, t),
            TableSource::Function { .. } => false,
        })
    }
    body(&sel.body, table)
}
