//! Foreign key enforcement, as SQLite does it once `PRAGMA foreign_keys`
//! is on (it is off by default, in SQLite and here).
//!
//! SQLite's design is followed closely (its `fkey.c`): every change to a
//! child or parent row adjusts a counter of rows that break a foreign key,
//! instead of failing at once, so a statement may break a constraint for a
//! moment and repair it later. Immediate constraints use a counter that
//! must be zero when the statement ends; deferred ones (`DEFERRABLE
//! INITIALLY DEFERRED`, or every constraint while `PRAGMA
//! defer_foreign_keys` is on) use one that must be zero at COMMIT. A
//! decrement only happens while its counter is above zero, as in SQLite.
//!
//! ON DELETE / ON UPDATE actions run as ordinary DELETE and UPDATE
//! statements on the child table (SQLite runs them as triggers), so child
//! triggers fire and actions cascade further. RESTRICT fails at once,
//! even for a deferred constraint (only `defer_foreign_keys` holds it
//! back), as SQLite's documentation describes.
//!
//! Lookups are SELECTs against the parent or child table, so an index on
//! the key is used when there is one. The parent key value is written as
//! a literal compared with the parent column (or, for a child scan, with
//! the child column under the parent column's collation). SQLite applies
//! the parent column's affinity in the child scan as well; the two differ
//! only when parent and child key columns have different affinities.

use crate::db::Database;
use crate::error::{Error, Result};
use crate::schema::Table;
use crate::sql::ast::{
    self, Expr as AExpr, FkAction, ForeignKey, FromItem, Indexed, JoinKind, OnConflict, TableSource,
};
use crate::value::Value;
use std::cell::Cell;
use std::rc::Rc;

/// Per-connection foreign key state.
#[derive(Default)]
pub struct FkState {
    /// `PRAGMA foreign_keys`.
    pub on: Cell<bool>,
    /// `PRAGMA defer_foreign_keys`: every constraint acts as deferred until
    /// the transaction ends.
    pub defer: Cell<bool>,
    /// Outstanding violations of deferred constraints (this transaction;
    /// SQLite's `nDeferredCons`).
    pub deferred: Cell<i64>,
    /// Changes counted while `defer_foreign_keys` was on, for any key
    /// (SQLite's `nDeferredImmCons`); also checked at COMMIT.
    pub deferred_imm: Cell<i64>,
    /// Outstanding violations of immediate constraints (this statement).
    pub immediate: Cell<i64>,
    /// The two transaction counts when each open savepoint began.
    pub saved: std::cell::RefCell<Vec<(i64, i64)>>,
    /// The statement is a top-level INSERT of one row with no triggers or
    /// REPLACE: SQLite then fails an immediate key at once.
    pub single: Cell<bool>,
    /// Set when it did: SQLite has no statement journal to undo the
    /// deferred count with, so what the row added to it stays.
    pub keep_deferred: Cell<bool>,
    /// Depth of foreign key action statements now running.
    pub nested: Cell<u32>,
}

/// At the end of a statement: immediate constraints must hold, and so
/// must deferred ones when the statement is its own transaction.
pub(crate) fn check_statement(db: &Database) -> Result<()> {
    let immediate = db.fk.immediate.replace(0);
    if immediate > 0 || (!db.explicit_txn.get() && outstanding(db)) {
        return Err(Error::Constraint(FAILED.into()));
    }
    Ok(())
}

/// At COMMIT: every deferred constraint must hold (if not, the
/// transaction stays open, as in SQLite).
pub(crate) fn check_commit(db: &Database) -> Result<()> {
    if outstanding(db) {
        return Err(Error::Constraint(FAILED.into()));
    }
    Ok(())
}

/// Are deferred violations outstanding (what COMMIT checks)?
fn outstanding(db: &Database) -> bool {
    db.fk.deferred.get() + db.fk.deferred_imm.get() > 0
}

/// The transaction counts, to restore after a failed statement or at
/// ROLLBACK TO.
pub(crate) fn snapshot(db: &Database) -> (i64, i64) {
    (db.fk.deferred.get(), db.fk.deferred_imm.get())
}

pub(crate) fn restore(db: &Database, s: (i64, i64)) {
    db.fk.deferred.set(s.0);
    db.fk.deferred_imm.set(s.1);
}

/// A transaction ended (committed or rolled back): counts start again,
/// and `defer_foreign_keys` switches itself off.
pub(crate) fn end_transaction(db: &Database) {
    db.fk.deferred.set(0);
    db.fk.deferred_imm.set(0);
    db.fk.immediate.set(0);
    db.fk.defer.set(false);
    db.fk.saved.borrow_mut().clear();
}

/// The value of a boolean pragma (`ON`, `yes`, `true`, a number ...).
pub(crate) fn truthy(v: &str) -> bool {
    let v = v.trim().trim_matches(|c| c == '\'' || c == '"');
    match v.to_ascii_lowercase().as_str() {
        "on" | "yes" | "true" => true,
        "off" | "no" | "false" => false,
        n => n.parse::<i64>().map(|i| i != 0).unwrap_or(false),
    }
}

pub const FAILED: &str = "FOREIGN KEY constraint failed";

/// SQLite's three counters (`OP_FkCounter`): while `defer_foreign_keys`
/// is on every change goes to the deferred-immediate count; otherwise a
/// deferred key's to the deferred count, an immediate key's to the
/// statement's.
#[derive(Clone, Copy)]
enum Which {
    Deferred,
    DeferredImm,
    Immediate,
}

/// Counter changes made by one call, so they can be taken back.
#[derive(Default)]
pub(crate) struct Ledger(Vec<(Which, i64)>);

impl Ledger {
    /// Take back every change in this ledger.
    pub(crate) fn undo(self, db: &Database) {
        for (w, n) in self.0 {
            let c = counter(db, w);
            c.set(c.get() - n);
        }
    }
}

fn counter(db: &Database, w: Which) -> &Cell<i64> {
    match w {
        Which::Deferred => &db.fk.deferred,
        Which::DeferredImm => &db.fk.deferred_imm,
        Which::Immediate => &db.fk.immediate,
    }
}

/// Does this key wait for COMMIT (a deferred key, or any key while
/// `defer_foreign_keys` is on)?
fn is_deferred(db: &Database, fk: &ForeignKey) -> bool {
    fk.deferred || db.fk.defer.get()
}

fn add(db: &Database, fk: &ForeignKey, n: i64, ledger: &mut Ledger) {
    if n == 0 {
        return;
    }
    let w = if db.fk.defer.get() {
        Which::DeferredImm
    } else if fk.deferred {
        Which::Deferred
    } else {
        Which::Immediate
    };
    let c = counter(db, w);
    c.set(c.get() + n);
    ledger.0.push((w, n));
}

/// A decrement happens only while there is something to repair (SQLite's
/// `OP_FkIfZero`, which looks at the key's own counter and at the
/// deferred-immediate one): rows that already broke a key before
/// enforcement was turned on can not cancel out new violations.
fn guarded(db: &Database, fk: &ForeignKey) -> bool {
    let own = if fk.deferred {
        db.fk.deferred.get()
    } else {
        db.fk.immediate.get()
    };
    own > 0 || db.fk.deferred_imm.get() > 0
}

pub(crate) fn mismatch(child: &str, parent: &str) -> Error {
    Error::Sql(format!(
        "foreign key mismatch - \"{child}\" referencing \"{parent}\""
    ))
}

/// The name of the file a table lives in.
fn file_of(db: &Database, t: &Table) -> String {
    db.file_name(t.file())
}

/// A foreign key with its parent table and parent key columns resolved
/// (`cols[i]` is the parent column matched by the child's i-th column).
pub(crate) struct Resolved {
    pub parent: Rc<Table>,
    pub cols: Vec<usize>,
}

/// Find the parent key of `fk`. An error if the parent table does not
/// exist, or its key columns are not its primary key or a UNIQUE index
/// ("foreign key mismatch").
pub(crate) fn resolve(db: &Database, child: &Table, fk: &ForeignKey) -> Result<Resolved> {
    let file = file_of(db, child);
    let schema = db.schema();
    let Some(parent) = schema.table_in(Some(&file), &fk.parent)? else {
        return Err(Error::Sql(format!("no such table: {file}.{}", fk.parent)));
    };
    let bad = || mismatch(&child.name, &fk.parent);
    let implicit = fk.parent_columns.is_empty();
    let cols: Vec<usize> = if implicit {
        parent.declared_pk.clone()
    } else {
        fk.parent_columns
            .iter()
            .map(|n| parent.column_index(n).ok_or_else(bad))
            .collect::<Result<_>>()?
    };
    if cols.is_empty() || cols.len() != fk.columns.len() {
        return Err(bad());
    }
    let ok = if cols.len() == 1 && parent.ipk == Some(cols[0]) {
        true
    } else {
        parent
            .indexes
            .iter()
            .chain(parent.pk_index.iter())
            .any(|ix| {
                ix.unique
                    && ix.where_.is_none()
                    && ix.exprs.is_empty()
                    && ix.cols.len() == cols.len()
                    && cols.iter().all(|c| ix.cols.iter().any(|k| k.col == *c))
                    && (implicit
                        || ix
                            .cols
                            .iter()
                            .all(|k| k.collation == parent.columns[k.col].collation))
            })
    };
    if !ok {
        return Err(bad());
    }
    Ok(Resolved { parent, cols })
}

/// Every foreign key in the same file that names `parent` as its parent:
/// (child table, the key).
pub(crate) fn referencing(db: &Database, parent: &Table) -> Vec<(Rc<Table>, ForeignKey)> {
    let file = file_of(db, parent);
    let schema = db.schema();
    let Some(s) = schema.db(&file) else {
        return Vec::new();
    };
    let mut tables: Vec<&Rc<Table>> = s.tables.values().collect();
    tables.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = Vec::new();
    for t in tables {
        for fk in &t.fks {
            if fk.parent.eq_ignore_ascii_case(&parent.name) {
                out.push((t.clone(), fk.clone()));
            }
        }
    }
    out
}

/// Whether foreign keys are on and `table` takes part in one, as a child
/// or as a parent.
pub(crate) fn involved(db: &Database, table: &Table) -> bool {
    db.fk.on.get() && (!table.fks.is_empty() || !referencing(db, table).is_empty())
}

fn name(n: &str) -> AExpr {
    AExpr::Name {
        table: None,
        name: n.to_string(),
        dq: false,
    }
}

fn lit(v: &Value) -> AExpr {
    AExpr::Literal(v.clone())
}

fn and_all(terms: Vec<AExpr>) -> Option<AExpr> {
    terms
        .into_iter()
        .reduce(|a, b| AExpr::Binary(ast::BinaryOp::And, Box::new(a), Box::new(b)))
}

fn eq(a: AExpr, b: AExpr) -> AExpr {
    AExpr::Binary(ast::BinaryOp::Eq, Box::new(a), Box::new(b))
}

fn from(file: &str, table: &str) -> Vec<FromItem> {
    vec![FromItem {
        join: JoinKind::Inner,
        natural: false,
        source: TableSource::Table {
            schema: Some(file.to_string()),
            name: table.to_string(),
        },
        alias: None,
        on: None,
        using: Vec::new(),
        indexed: Indexed::Any,
    }]
}

fn first_int(db: &Database, sel: &ast::Select) -> Result<i64> {
    let rs = db.run_select(sel, true)?;
    Ok(match rs.rows.first().and_then(|r| r.first()) {
        Some(Value::Int(n)) => *n,
        _ => 0,
    })
}

/// The child key of `fk` in a row of `child` (None if a value is NULL:
/// such a row refers to nothing).
fn child_key(child: &Table, fk: &ForeignKey, row: &[Value]) -> Option<Vec<Value>> {
    let mut out = Vec::new();
    for n in &fk.columns {
        let i = child.column_index(n)?;
        if row[i].is_null() {
            return None;
        }
        out.push(row[i].clone());
    }
    Some(out)
}

/// The parent key values of a parent row (None if one is NULL).
fn parent_key(r: &Resolved, row: &[Value]) -> Option<Vec<Value>> {
    let vals: Vec<Value> = r.cols.iter().map(|c| row[*c].clone()).collect();
    if vals.iter().any(Value::is_null) {
        None
    } else {
        Some(vals)
    }
}

/// Does a parent row with this key exist?
fn parent_exists(db: &Database, r: &Resolved, key: &[Value]) -> Result<bool> {
    let terms = r
        .cols
        .iter()
        .zip(key)
        .map(|(c, v)| eq(name(&r.parent.columns[*c].name), lit(v)))
        .collect();
    let mut sel = crate::write::select_of(
        vec![crate::write::result(lit(&Value::Int(1)))],
        from(&file_of(db, &r.parent), &r.parent.name),
        and_all(terms),
    );
    sel.limit = Some(lit(&Value::Int(1)));
    Ok(first_int(db, &sel)? == 1)
}

/// The WHERE that finds the child rows pointing at parent key `key`.
fn children_where(fk: &ForeignKey, r: &Resolved, key: &[Value]) -> Option<AExpr> {
    let terms = fk
        .columns
        .iter()
        .zip(&r.cols)
        .zip(key)
        .map(|((c, p), v)| {
            // SQLite compares under the parent column's collation.
            let right = AExpr::Collate {
                expr: Box::new(lit(v)),
                collation: r.parent.columns[*p].collation.name().to_string(),
            };
            eq(name(c), right)
        })
        .collect();
    and_all(terms)
}

/// How many rows of `child` point at parent key `key`, leaving out the
/// row being changed when the table refers to itself.
fn count_children(
    db: &Database,
    child: &Table,
    fk: &ForeignKey,
    r: &Resolved,
    key: &[Value],
    skip: Option<(i64, &[Value])>,
) -> Result<i64> {
    let mut wh = children_where(fk, r, key);
    if let Some((rowid, row)) = skip {
        if same_table(child, &r.parent) {
            let not_me = if child.without_rowid {
                let pk = child
                    .pk_index
                    .clone()
                    .expect("a WITHOUT ROWID table has a key");
                and_all(
                    pk.cols
                        .iter()
                        .map(|k| eq(name(&child.columns[k.col].name), lit(&row[k.col])))
                        .collect(),
                )
            } else {
                crate::write::rowid_name_of(child).map(|n| eq(name(n), lit(&Value::Int(rowid))))
            };
            if let Some(me) = not_me {
                let not = AExpr::Unary(ast::UnaryOp::Not, Box::new(me));
                wh = and_all(wh.into_iter().chain([not]).collect());
            }
        }
    }
    let sel = crate::write::select_of(
        vec![crate::write::result(AExpr::Function {
            name: "count".into(),
            args: Vec::new(),
            distinct: false,
            star: true,
            filter: None,
            over: None,
        })],
        from(&file_of(db, child), &child.name),
        wh,
    );
    first_int(db, &sel)
}

/// Is the row its own parent (a table that refers to itself)?
fn own_parent(child: &Table, r: &Resolved, key: &[Value], row: &[Value]) -> bool {
    same_table(child, &r.parent)
        && r.cols.iter().zip(key).all(|(p, v)| {
            let pc = &r.parent.columns[*p];
            v.clone()
                .apply_affinity(pc.affinity)
                .compare(&row[*p], pc.collation)
                .is_eq()
        })
}

fn same_table(a: &Table, b: &Table) -> bool {
    Rc::ptr_eq(a.file(), b.file()) && a.name.eq_ignore_ascii_case(&b.name)
}

/// What a statement may do to the rows of a table, for [`prepare`].
pub(crate) enum Change<'a> {
    /// INSERT; `replace` when a REPLACE conflict may delete rows.
    Insert {
        replace: bool,
    },
    Delete,
    /// UPDATE of these columns; `replace` as for an insert.
    Update {
        cols: &'a dyn Fn(usize) -> bool,
        replace: bool,
    },
}

/// Check every foreign key a statement may touch before it runs, raising
/// the errors SQLite raises when it prepares one: a missing parent table,
/// or a parent key that is not unique ("foreign key mismatch"). Like
/// SQLite, this follows the ON DELETE / ON UPDATE actions to the child
/// tables they would change.
pub(crate) fn prepare(db: &Database, table: &Table, change: Change) -> Result<()> {
    if !db.fk.on.get() {
        return Ok(());
    }
    let mut seen = Vec::new();
    prepare_in(db, table, &change, &mut seen)
}

fn prepare_in(
    db: &Database,
    table: &Table,
    change: &Change,
    seen: &mut Vec<(String, u8)>,
) -> Result<()> {
    let tag = match change {
        Change::Insert { .. } => 0,
        Change::Delete => 1,
        Change::Update { .. } => 2,
    };
    if seen
        .iter()
        .any(|(n, t)| *t == tag && n.eq_ignore_ascii_case(&table.name))
    {
        return Ok(());
    }
    seen.push((table.name.clone(), tag));
    let set = |fk: &ForeignKey| match change {
        Change::Update { cols, .. } => fk
            .columns
            .iter()
            .any(|n| table.column_index(n).is_some_and(cols)),
        _ => true,
    };
    for fk in table.fks.iter().rev().filter(|f| set(f)) {
        resolve(db, table, fk)?;
    }
    let deletes = match change {
        Change::Insert { replace } | Change::Update { replace, .. } => *replace,
        Change::Delete => true,
    };
    for (child, fk) in referencing(db, table) {
        let key_set = match change {
            Change::Update { cols, .. } => parent_key_named(table, &fk).iter().any(|c| cols(*c)),
            _ => false,
        };
        if !deletes && !key_set {
            continue;
        }
        resolve(db, &child, &fk)?;
        let cols: Vec<usize> = fk
            .columns
            .iter()
            .filter_map(|n| child.column_index(n))
            .collect();
        let in_key = |c: usize| cols.contains(&c);
        let sets = |a: FkAction| {
            matches!(
                a,
                FkAction::SetNull | FkAction::SetDefault | FkAction::Cascade
            )
        };
        if deletes && fk.on_delete == FkAction::Cascade {
            prepare_in(db, &child, &Change::Delete, seen)?;
        }
        if (deletes && fk.on_delete != FkAction::Cascade && sets(fk.on_delete))
            || (key_set && sets(fk.on_update))
        {
            let up = Change::Update {
                cols: &in_key,
                replace: false,
            };
            prepare_in(db, &child, &up, seen)?;
        }
    }
    Ok(())
}

/// The columns of `parent` that `fk` names as its parent key (its primary
/// key when it names none), without checking that they make a key.
pub(crate) fn parent_key_named(parent: &Table, fk: &ForeignKey) -> Vec<usize> {
    if fk.parent_columns.is_empty() {
        parent.declared_pk.clone()
    } else {
        fk.parent_columns
            .iter()
            .filter_map(|n| parent.column_index(n))
            .collect()
    }
}

/// Before a row is added (`row` with its rowid), or the new image of an
/// updated row: a child row with no parent is a violation; a parent row
/// repairs the violations of the child rows that point at it.
/// `changed` says which columns an UPDATE sets (None: an INSERT).
pub(crate) fn before_insert(
    db: &Database,
    table: &Table,
    row: &[Value],
    changed: Option<&dyn Fn(usize) -> bool>,
) -> Result<Ledger> {
    let mut ledger = Ledger::default();
    if !db.fk.on.get() {
        return Ok(ledger);
    }
    for fk in table.fks.iter().rev() {
        if !child_changed(table, fk, changed) {
            continue;
        }
        let r = resolve(db, table, fk)?;
        let Some(key) = child_key(table, fk, row) else {
            continue;
        };
        if own_parent(table, &r, &key, row) {
            continue;
        }
        if !parent_exists(db, &r, &key)? {
            if changed.is_none() && db.fk.single.get() && !is_deferred(db, fk) {
                db.fk.keep_deferred.set(true);
                return Err(Error::Constraint(FAILED.into()));
            }
            add(db, fk, 1, &mut ledger);
        }
    }
    for (child, fk) in referencing(db, table) {
        let Ok(r) = resolve(db, &child, &fk) else {
            continue;
        };
        if !parent_changed(&r, changed) || !guarded(db, &fk) {
            continue;
        }
        let Some(key) = parent_key(&r, row) else {
            continue;
        };
        let n = count_children(db, &child, &fk, &r, &key, None)?;
        add(db, &fk, -n, &mut ledger);
    }
    Ok(ledger)
}

/// Before a row is removed (or the old image of an updated row):
/// removing an orphan child repairs a violation; removing a parent that
/// child rows still point at is one per child (which ON DELETE actions
/// then repair). RESTRICT fails here unless the constraint is deferred.
pub(crate) fn before_delete(
    db: &Database,
    table: &Table,
    rowid: i64,
    row: &[Value],
    changed: Option<&dyn Fn(usize) -> bool>,
) -> Result<Ledger> {
    let mut ledger = Ledger::default();
    if !db.fk.on.get() {
        return Ok(ledger);
    }
    for fk in table.fks.iter().rev() {
        if !child_changed(table, fk, changed) {
            continue;
        }
        let r = resolve(db, table, fk)?;
        let Some(key) = child_key(table, fk, row) else {
            continue;
        };
        if !guarded(db, fk) {
            continue;
        }
        if !parent_exists(db, &r, &key)? {
            add(db, fk, -1, &mut ledger);
        }
    }
    for (child, fk) in referencing(db, table) {
        let r = resolve(db, &child, &fk)?;
        if !parent_changed(&r, changed) {
            continue;
        }
        let Some(key) = parent_key(&r, row) else {
            continue;
        };
        let n = count_children(db, &child, &fk, &r, &key, Some((rowid, row)))?;
        let action = if changed.is_some() {
            fk.on_update
        } else {
            fk.on_delete
        };
        if action == FkAction::Restrict && n > 0 && !db.fk.defer.get() && changed.is_none() {
            return Err(Error::Constraint(FAILED.into()));
        }
        add(db, &fk, n, &mut ledger);
    }
    Ok(ledger)
}

/// After a row was removed: run the ON DELETE actions of the keys that
/// point at it.
pub(crate) fn after_delete(db: &Database, table: &Table, row: &[Value]) -> Result<()> {
    if !db.fk.on.get() {
        return Ok(());
    }
    for (child, fk) in referencing(db, table) {
        let r = resolve(db, &child, &fk)?;
        let Some(key) = parent_key(&r, row) else {
            continue;
        };
        let wh = children_where(&fk, &r, &key);
        match fk.on_delete {
            FkAction::Cascade => run(
                db,
                ast::Stmt::Delete(ast::Delete {
                    db: Some(file_of(db, &child)),
                    table: child.name.clone(),
                    with: Vec::new(),
                    returning: Vec::new(),
                    where_: wh,
                }),
            )?,
            FkAction::SetNull | FkAction::SetDefault => {
                set_children(db, &child, &fk, fk.on_delete, None, wh)?
            }
            FkAction::NoAction | FkAction::Restrict => {}
        }
    }
    Ok(())
}

/// After a row was updated: run the ON UPDATE actions of the keys that
/// point at it, when the key really changed.
pub(crate) fn after_update(
    db: &Database,
    table: &Table,
    old: &[Value],
    new: &[Value],
    changed: &dyn Fn(usize) -> bool,
) -> Result<()> {
    if !db.fk.on.get() {
        return Ok(());
    }
    for (child, fk) in referencing(db, table) {
        let r = resolve(db, &child, &fk)?;
        if !parent_changed(&r, Some(changed)) {
            continue;
        }
        let Some(key) = parent_key(&r, old) else {
            continue;
        };
        // The key is unchanged when every column IS its old value (under
        // the column's collation, as `old.x IS new.x` compares).
        let same = r.cols.iter().all(|c| {
            old[*c]
                .compare(&new[*c], table.columns[*c].collation)
                .is_eq()
        });
        if same {
            continue;
        }
        let wh = children_where(&fk, &r, &key);
        match fk.on_update {
            FkAction::Restrict => {
                if !db.fk.defer.get() && count_children(db, &child, &fk, &r, &key, None)? > 0 {
                    return Err(Error::Constraint(FAILED.into()));
                }
            }
            FkAction::Cascade => {
                let vals: Vec<Value> = r.cols.iter().map(|c| new[*c].clone()).collect();
                set_children(db, &child, &fk, FkAction::Cascade, Some(&vals), wh)?
            }
            FkAction::SetNull | FkAction::SetDefault => {
                set_children(db, &child, &fk, fk.on_update, None, wh)?
            }
            FkAction::NoAction => {}
        }
    }
    Ok(())
}

/// `UPDATE child SET <key> = ... WHERE <points at the old parent key>`.
fn set_children(
    db: &Database,
    child: &Table,
    fk: &ForeignKey,
    action: FkAction,
    new: Option<&[Value]>,
    wh: Option<AExpr>,
) -> Result<()> {
    let mut sets = Vec::new();
    for (i, c) in fk.columns.iter().enumerate() {
        let e = match action {
            FkAction::Cascade => lit(&new.expect("a cascade has new values")[i]),
            FkAction::SetDefault => child
                .column_index(c)
                .and_then(|j| child.columns[j].default.clone())
                .unwrap_or(AExpr::Literal(Value::Null)),
            _ => AExpr::Literal(Value::Null),
        };
        sets.push((c.clone(), e));
    }
    run(
        db,
        ast::Stmt::Update(ast::Update {
            db: Some(file_of(db, child)),
            table: child.name.clone(),
            alias: None,
            with: Vec::new(),
            from: Vec::new(),
            returning: Vec::new(),
            sets,
            where_: wh,
            on_conflict: OnConflict::Default,
        }),
    )
}

/// Run an action's statement like a trigger body statement.
fn run(db: &Database, stmt: ast::Stmt) -> Result<()> {
    db.fk.nested.set(db.fk.nested.get() + 1);
    let rs = crate::write::run_nested(db, &stmt);
    db.fk.nested.set(db.fk.nested.get() - 1);
    let rs = rs?;
    let mut c = crate::func::counters();
    c.total_changes += rs.changes as i64;
    crate::func::set_counters(c);
    Ok(())
}

/// Does this change touch the child key of `fk`? (An INSERT or DELETE
/// always does.)
fn child_changed(table: &Table, fk: &ForeignKey, changed: Option<&dyn Fn(usize) -> bool>) -> bool {
    match changed {
        None => true,
        Some(f) => fk
            .columns
            .iter()
            .any(|n| table.column_index(n).is_some_and(f)),
    }
}

/// Does this change touch the parent key?
fn parent_changed(r: &Resolved, changed: Option<&dyn Fn(usize) -> bool>) -> bool {
    match changed {
        None => true,
        Some(f) => r.cols.iter().any(|c| f(*c)),
    }
}

/// Must DROP TABLE empty `t` first? Yes when foreign keys are on and
/// another table refers to it, or when it is the child of a deferred key
/// while deferred violations are outstanding (so its orphans stop
/// counting).
pub(crate) fn drop_needs_delete(db: &Database, t: &Table) -> bool {
    if !db.fk.on.get() {
        return false;
    }
    !referencing(db, t).is_empty()
        || (t.fks.iter().any(|f| is_deferred(db, f))
            && db.fk.deferred.get() + db.fk.deferred_imm.get() > 0)
}

/// After DROP TABLE emptied the table: immediate violations stop it
/// before the schema changes.
pub(crate) fn check_drop(db: &Database) -> Result<()> {
    if !db.fk.defer.get() && (db.fk.immediate.get() > 0 || db.fk.deferred_imm.get() > 0) {
        return Err(Error::Constraint(FAILED.into()));
    }
    Ok(())
}

/// `PRAGMA foreign_key_list(t)`: one row per key column, newest key first
/// (SQLite numbers keys from the last declared).
pub fn list_rows(t: &Table) -> Vec<Vec<Value>> {
    let mut rows = Vec::new();
    for (id, fk) in t.fks.iter().rev().enumerate() {
        for (seq, c) in fk.columns.iter().enumerate() {
            rows.push(vec![
                Value::Int(id as i64),
                Value::Int(seq as i64),
                Value::text(&fk.parent),
                Value::text(c),
                fk.parent_columns.get(seq).map_or(Value::Null, Value::text),
                Value::text(fk.on_update.name()),
                Value::text(fk.on_delete.name()),
                Value::text("NONE"),
            ]);
        }
    }
    rows
}

/// `PRAGMA foreign_key_check`: every child row whose parent is missing,
/// as (table, rowid, parent, key id). Works whether or not enforcement is
/// on, as in SQLite.
pub(crate) fn check(db: &Database, file: &str, only: Option<&str>) -> Result<Vec<Vec<Value>>> {
    let schema = db.schema();
    let tables: Vec<Rc<Table>> = match only {
        Some(n) => match schema.table_in(Some(file), n)? {
            Some(t) => vec![t],
            None => return Err(Error::Sql(format!("no such table: {n}"))),
        },
        None => {
            let Some(s) = schema.db(file) else {
                return Ok(Vec::new());
            };
            // SQLite walks its table hash, which for a small schema lists
            // the tables newest first.
            let pos = |t: &Table| {
                s.rows
                    .iter()
                    .position(|r| r.kind == "table" && r.name.eq_ignore_ascii_case(&t.name))
                    .unwrap_or(0)
            };
            let mut v: Vec<Rc<Table>> = s.tables.values().cloned().collect();
            v.sort_by_key(|t| std::cmp::Reverse(pos(t)));
            v
        }
    };
    let mut out = Vec::new();
    for t in tables {
        // Keys in id order (the last declared is 0), each resolved once.
        let mut keys = Vec::new();
        for (id, fk) in t.fks.iter().rev().enumerate() {
            let r = match schema.table_in(Some(file), &fk.parent)? {
                Some(_) => Some(resolve(db, &t, fk)?),
                None => None,
            };
            keys.push((id as i64, fk, r));
        }
        if keys.is_empty() {
            continue;
        }
        for (rowid, row) in crate::write::rows_of(db, &t)? {
            for (id, fk, r) in &keys {
                let Some(key) = child_key(&t, fk, &row) else {
                    continue;
                };
                let found = match r {
                    Some(r) => parent_exists(db, r, &key)?,
                    None => false,
                };
                if !found {
                    out.push(vec![
                        Value::text(&t.name),
                        if t.without_rowid {
                            Value::Null
                        } else {
                            Value::Int(rowid)
                        },
                        Value::text(&fk.parent),
                        Value::Int(*id),
                    ]);
                }
            }
        }
    }
    Ok(out)
}
