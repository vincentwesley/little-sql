//! A hand-written recursive-descent parser. Expressions use precedence
//! climbing with SQLite's operator precedence table.

use super::ast::*;
use super::lexer::{tokenize, Tok, Token};
use crate::error::{Error, Result};
use crate::value::Value;

/// Words that can never be used as a bare identifier or alias.
const RESERVED: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "AS",
    "AUTOINCREMENT",
    "BETWEEN",
    "CASE",
    "CHECK",
    "COLLATE",
    "COMMIT",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "DEFAULT",
    "DEFERRABLE",
    "DELETE",
    "DISTINCT",
    "DROP",
    "ELSE",
    "ESCAPE",
    "EXCEPT",
    "EXISTS",
    "FOREIGN",
    "FROM",
    "FULL",
    "GROUP",
    "HAVING",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "LEFT",
    "LIMIT",
    "NATURAL",
    "NOT",
    "NOTNULL",
    "NULL",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "PRIMARY",
    "REFERENCES",
    "RIGHT",
    "SELECT",
    "SET",
    "TABLE",
    "THEN",
    "TO",
    "TRANSACTION",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "RETURNING",
    "WINDOW",
];

pub fn is_reserved(word: &str) -> bool {
    RESERVED.iter().any(|k| word.eq_ignore_ascii_case(k))
}

pub struct Parser<'a> {
    sql: &'a str,
    toks: Vec<Token>,
    pos: usize,
    depth: usize,
    /// Token spans of `X AND 0` expressions folded to 0 (see `bare_zero`).
    folded_and: Vec<(usize, usize)>,
    /// Parameter numbering for the current statement, as SQLite does it:
    /// `?` takes the next number, `?N` is N, a name keeps the number it got
    /// the first time.
    param_max: usize,
    param_names: Vec<(String, usize)>,
}

/// Parse every statement in `sql`. Each statement is returned with its
/// source text (needed to store `CREATE` statements in the schema table).
pub fn parse_statements(sql: &str) -> Result<Vec<(Stmt, String)>> {
    let mut p = Parser {
        sql,
        toks: tokenize(sql)?,
        pos: 0,
        depth: 0,
        folded_and: Vec::new(),
        param_max: 0,
        param_names: Vec::new(),
    };
    let mut out = Vec::new();
    loop {
        while p.eat_op(";") {}
        if p.at_eof() {
            return Ok(out);
        }
        let start = p.toks[p.pos].start;
        p.param_max = 0;
        p.param_names.clear();
        let stmt = p.statement()?;
        let end = p.toks[p.pos - 1].end;
        if !p.at_eof() && !p.eat_op(";") {
            return Err(p.unexpected());
        }
        out.push((stmt, sql[start..end].to_string()));
    }
}

/// Parse exactly one statement.
pub fn parse_one(sql: &str) -> Result<Stmt> {
    let mut v = parse_statements(sql)?;
    match v.len() {
        1 => Ok(v.pop().unwrap().0),
        0 => Err(Error::Parse("empty statement".into())),
        _ => Err(Error::Parse("expected a single statement".into())),
    }
}

/// Parse a standalone expression (used for stored DEFAULT values).
pub fn parse_expr(sql: &str) -> Result<Expr> {
    let mut p = Parser {
        sql,
        toks: tokenize(sql)?,
        pos: 0,
        depth: 0,
        folded_and: Vec::new(),
        param_max: 0,
        param_names: Vec::new(),
    };
    let e = p.expr()?;
    if !p.at_eof() {
        return Err(p.unexpected());
    }
    Ok(e)
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }

    fn peek_at(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].tok
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek(), Tok::Eof)
    }

    fn advance(&mut self) -> Tok {
        let t = self.toks[self.pos].tok.clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn unexpected(&self) -> Error {
        let t = &self.toks[self.pos];
        if matches!(t.tok, Tok::Eof) {
            Error::Parse("incomplete input".into())
        } else {
            Error::Parse(format!(
                "near \"{}\": syntax error",
                &self.sql[t.start..t.end]
            ))
        }
    }

    fn is_kw_at(&self, n: usize, kw: &str) -> bool {
        matches!(self.peek_at(n), Tok::Word(w) if w.eq_ignore_ascii_case(kw))
    }

    fn is_kw(&self, kw: &str) -> bool {
        self.is_kw_at(0, kw)
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.is_kw(kw) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_kw(&mut self, kw: &str) -> Result<()> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Tok::Op(o) if *o == op)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if self.is_op(op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_op(&mut self, op: &str) -> Result<()> {
        if self.eat_op(op) {
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    /// An identifier: a non-reserved bare word or any quoted name.
    fn ident(&mut self) -> Result<String> {
        match self.peek() {
            Tok::Word(w) if !is_reserved(w) => {
                let w = w.clone();
                self.pos += 1;
                Ok(w)
            }
            Tok::Quoted { name, .. } => {
                let n = name.clone();
                self.pos += 1;
                Ok(n)
            }
            Tok::Str(s) => {
                // SQLite accepts 'name' where an identifier is required.
                let s = s.clone();
                self.pos += 1;
                Ok(s)
            }
            _ => Err(self.unexpected()),
        }
    }

    /// `[schema.]name`, keeping the schema.
    fn qualified(&mut self) -> Result<(Option<String>, String)> {
        let first = self.ident()?;
        if self.eat_op(".") {
            return Ok((Some(first), self.ident()?));
        }
        Ok((None, first))
    }

    /// `[schema.]name`, discarding the schema.
    fn qualified_name(&mut self) -> Result<String> {
        let first = self.ident()?;
        if self.eat_op(".") {
            return self.ident();
        }
        Ok(first)
    }

    fn opt_alias(&mut self) -> Result<Option<String>> {
        if self.eat_kw("AS") {
            return Ok(Some(self.ident()?));
        }
        match self.peek() {
            // `t INDEXED BY i` and `t NOT INDEXED` are not aliases.
            Tok::Word(w) if w.eq_ignore_ascii_case("INDEXED") && self.is_kw_at(1, "BY") => Ok(None),
            Tok::Word(w) if !is_reserved(w) => Ok(Some(self.ident()?)),
            Tok::Quoted { .. } | Tok::Str(_) => Ok(Some(self.ident()?)),
            _ => Ok(None),
        }
    }

    fn unsupported<T>(&self, what: &str) -> Result<T> {
        Err(Error::Unsupported(what.to_string()))
    }

    // ---------------------------------------------------------------- statements

    fn statement(&mut self) -> Result<Stmt> {
        if self.eat_kw("EXPLAIN") {
            let query_plan = if self.eat_kw("QUERY") {
                self.expect_kw("PLAN")?;
                true
            } else {
                false
            };
            return Ok(Stmt::Explain {
                query_plan,
                stmt: Box::new(self.statement()?),
            });
        }
        if self.is_kw("WITH") {
            // A WITH clause may also lead an INSERT.
            let save = self.pos;
            let with = self.with_clause()?;
            if self.is_kw("INSERT") || self.is_kw("REPLACE") {
                let mut stmt = self.insert()?;
                if let Stmt::Insert(ins) = &mut stmt {
                    if let InsertSource::Select(sel) = &mut ins.source {
                        let mut all = with;
                        all.append(&mut sel.with);
                        sel.with = all;
                    }
                }
                return Ok(stmt);
            }
            if self.is_kw("UPDATE") || self.is_kw("DELETE") {
                let mut stmt = self.statement()?;
                match &mut stmt {
                    Stmt::Update(u) => u.with = with,
                    Stmt::Delete(d) => d.with = with,
                    _ => {}
                }
                return Ok(stmt);
            }
            self.pos = save;
        }
        if self.is_kw("SELECT") || self.is_kw("VALUES") || self.is_kw("WITH") {
            return Ok(Stmt::Select(self.select()?));
        }
        if self.eat_kw("CREATE") {
            return self.create();
        }
        if self.eat_kw("DROP") {
            let kind = if self.eat_kw("TABLE") {
                DropKind::Table
            } else if self.eat_kw("INDEX") {
                DropKind::Index
            } else if self.eat_kw("VIEW") {
                DropKind::View
            } else if self.eat_kw("TRIGGER") {
                DropKind::Trigger
            } else {
                return Err(self.unexpected());
            };
            let if_exists = if self.eat_kw("IF") {
                self.expect_kw("EXISTS")?;
                true
            } else {
                false
            };
            let (db, name) = self.qualified()?;
            return Ok(Stmt::Drop {
                kind,
                if_exists,
                db,
                name,
            });
        }
        if self.is_kw("INSERT") || self.is_kw("REPLACE") {
            return self.insert();
        }
        if self.eat_kw("UPDATE") {
            return self.update();
        }
        if self.eat_kw("DELETE") {
            self.expect_kw("FROM")?;
            let (db, table) = self.qualified()?;
            let where_ = if self.eat_kw("WHERE") {
                Some(self.expr()?)
            } else {
                None
            };
            let returning = self.returning()?;
            return Ok(Stmt::Delete(Delete {
                db,
                table,
                with: Vec::new(),
                where_,
                returning,
            }));
        }
        if self.eat_kw("BEGIN") {
            let _ = self.eat_kw("DEFERRED") || self.eat_kw("IMMEDIATE") || self.eat_kw("EXCLUSIVE");
            self.eat_kw("TRANSACTION");
            return Ok(Stmt::Begin);
        }
        if self.eat_kw("COMMIT") || self.eat_kw("END") {
            self.eat_kw("TRANSACTION");
            return Ok(Stmt::Commit);
        }
        if self.eat_kw("ROLLBACK") {
            self.eat_kw("TRANSACTION");
            if self.eat_kw("TO") {
                self.eat_kw("SAVEPOINT");
                return Ok(Stmt::RollbackTo(self.ident()?));
            }
            return Ok(Stmt::Rollback);
        }
        if self.eat_kw("ALTER") {
            self.expect_kw("TABLE")?;
            let (db, table) = self.qualified()?;
            let action = if self.eat_kw("RENAME") {
                if self.eat_kw("TO") {
                    AlterAction::RenameTable(self.ident()?)
                } else {
                    self.eat_kw("COLUMN");
                    let from = self.ident()?;
                    self.expect_kw("TO")?;
                    AlterAction::RenameColumn {
                        from,
                        to: self.ident()?,
                    }
                }
            } else if self.eat_kw("ADD") {
                self.eat_kw("COLUMN");
                let start = self.toks[self.pos].start;
                let def = self.column_def()?;
                let end = self.toks[self.pos - 1].end;
                AlterAction::AddColumn {
                    def: Box::new(def),
                    text: self.sql[start..end].to_string(),
                }
            } else if self.eat_kw("DROP") {
                self.eat_kw("COLUMN");
                AlterAction::DropColumn(self.ident()?)
            } else {
                return Err(self.unexpected());
            };
            return Ok(Stmt::AlterTable { db, table, action });
        }
        if self.eat_kw("SAVEPOINT") {
            return Ok(Stmt::Savepoint(self.ident()?));
        }
        if self.eat_kw("RELEASE") {
            self.eat_kw("SAVEPOINT");
            return Ok(Stmt::Release(self.ident()?));
        }
        if self.eat_kw("PRAGMA") {
            let (db, name) = self.qualified()?;
            let value = if self.eat_op("=") {
                Some(self.pragma_value()?)
            } else if self.eat_op("(") {
                let v = self.pragma_value()?;
                self.expect_op(")")?;
                Some(v)
            } else {
                None
            };
            return Ok(Stmt::Pragma { db, name, value });
        }
        if self.eat_kw("REINDEX") {
            let name = if self.at_eof() || self.is_op(";") {
                None
            } else {
                Some(self.qualified_name()?)
            };
            return Ok(Stmt::Reindex(name));
        }
        for (kw, name) in [("ANALYZE", "ANALYZE"), ("VACUUM", "VACUUM")] {
            if self.eat_kw(kw) {
                while !self.at_eof() && !self.is_op(";") {
                    self.pos += 1;
                }
                return Ok(Stmt::Noop(name));
            }
        }
        if self.eat_kw("ATTACH") {
            self.eat_kw("DATABASE");
            let file = self.expr()?;
            self.expect_kw("AS")?;
            let name = match self.expr()? {
                Expr::Name {
                    table: None, name, ..
                } => name,
                Expr::Literal(Value::Text(t)) => t.to_string(),
                _ => return self.unsupported("ATTACH with a computed name"),
            };
            if self.eat_kw("KEY") {
                return self.unsupported("ATTACH ... KEY");
            }
            return Ok(Stmt::Attach { file, name });
        }
        if self.eat_kw("DETACH") {
            self.eat_kw("DATABASE");
            let name = match self.expr()? {
                Expr::Name {
                    table: None, name, ..
                } => name,
                Expr::Literal(Value::Text(t)) => t.to_string(),
                _ => return self.unsupported("DETACH with a computed name"),
            };
            return Ok(Stmt::Detach(name));
        }
        Err(self.unexpected())
    }

    fn pragma_value(&mut self) -> Result<String> {
        let neg = self.eat_op("-");
        let v = match self.advance() {
            Tok::Word(w) => w,
            Tok::Num(n) => n,
            Tok::Str(s) => s,
            Tok::Quoted { name, .. } => name,
            _ => return Err(self.unexpected()),
        };
        Ok(if neg { format!("-{v}") } else { v })
    }

    fn if_not_exists(&mut self) -> Result<bool> {
        if self.eat_kw("IF") {
            self.expect_kw("NOT")?;
            self.expect_kw("EXISTS")?;
            return Ok(true);
        }
        Ok(false)
    }

    fn create(&mut self) -> Result<Stmt> {
        let temp = self.eat_kw("TEMP") || self.eat_kw("TEMPORARY");
        if self.eat_kw("TABLE") {
            let if_not_exists = self.if_not_exists()?;
            let (db, name) = self.qualified()?;
            let mut st = self.create_table_body(name, temp, if_not_exists)?;
            if let Stmt::CreateTable(ct) = &mut st {
                ct.db = db;
            }
            return Ok(st);
        }
        if self.eat_kw("VIEW") {
            let if_not_exists = self.if_not_exists()?;
            let (db, name) = self.qualified()?;
            let mut columns = Vec::new();
            if self.eat_op("(") {
                loop {
                    columns.push(self.ident()?);
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.expect_op(")")?;
            }
            self.expect_kw("AS")?;
            let select = self.select()?;
            return Ok(Stmt::CreateView(CreateView {
                name,
                db,
                temp,
                if_not_exists,
                columns,
                select,
            }));
        }
        let unique = self.eat_kw("UNIQUE");
        if self.eat_kw("INDEX") {
            let if_not_exists = self.if_not_exists()?;
            let (db, name) = self.qualified()?;
            self.expect_kw("ON")?;
            let table = self.ident()?;
            self.expect_op("(")?;
            let columns = self.indexed_columns()?;
            self.expect_op(")")?;
            let where_ = if self.eat_kw("WHERE") {
                Some(self.expr()?)
            } else {
                None
            };
            let partial = where_.is_some();
            return Ok(Stmt::CreateIndex(CreateIndex {
                name,
                db,
                table,
                unique,
                if_not_exists,
                columns,
                partial,
                where_,
            }));
        }
        if self.eat_kw("TRIGGER") {
            return self.create_trigger(temp);
        }
        if self.is_kw("VIRTUAL") {
            return self.unsupported("virtual tables");
        }
        Err(self.unexpected())
    }

    /// `( expr )` after CHECK, keeping the expression's text.
    fn check_body(&mut self, name: Option<String>) -> Result<Check> {
        self.expect_op("(")?;
        let start = self.toks[self.pos].start;
        let expr = self.expr()?;
        let end = self.toks[self.pos - 1].end;
        self.expect_op(")")?;
        Ok(Check {
            name,
            expr,
            text: self.sql[start..end].to_string(),
        })
    }

    fn create_trigger(&mut self, temp: bool) -> Result<Stmt> {
        let if_not_exists = self.if_not_exists()?;
        let (db, name) = self.qualified()?;
        let timing = if self.eat_kw("BEFORE") {
            TriggerTiming::Before
        } else if self.eat_kw("AFTER") {
            TriggerTiming::After
        } else if self.eat_kw("INSTEAD") {
            self.expect_kw("OF")?;
            TriggerTiming::InsteadOf
        } else {
            TriggerTiming::Before
        };
        let event = if self.eat_kw("INSERT") {
            TriggerEvent::Insert
        } else if self.eat_kw("DELETE") {
            TriggerEvent::Delete
        } else if self.eat_kw("UPDATE") {
            let mut cols = Vec::new();
            if self.eat_kw("OF") {
                loop {
                    cols.push(self.ident()?);
                    if !self.eat_op(",") {
                        break;
                    }
                }
            }
            TriggerEvent::Update(cols)
        } else {
            return Err(self.unexpected());
        };
        self.expect_kw("ON")?;
        let (table_db, table) = self.qualified()?;
        if self.eat_kw("FOR") {
            self.expect_kw("EACH")?;
            self.expect_kw("ROW")?;
        }
        let when = if self.eat_kw("WHEN") {
            Some(self.expr()?)
        } else {
            None
        };
        self.expect_kw("BEGIN")?;
        let mut body = Vec::new();
        loop {
            while self.eat_op(";") {}
            if self.eat_kw("END") {
                break;
            }
            if self.at_eof() {
                return Err(Error::Parse("incomplete trigger: missing END".into()));
            }
            let stmt = self.statement()?;
            match stmt {
                Stmt::Select(_) | Stmt::Insert(_) | Stmt::Update(_) | Stmt::Delete(_) => {}
                _ => {
                    return Err(Error::Parse(
                        "only SELECT, INSERT, UPDATE and DELETE may appear in a trigger".into(),
                    ))
                }
            }
            body.push(stmt);
            if !self.is_kw("END") {
                self.expect_op(";")?;
            }
        }
        if body.is_empty() {
            return Err(Error::Parse(
                "a trigger needs at least one statement".into(),
            ));
        }
        Ok(Stmt::CreateTrigger(CreateTrigger {
            name,
            db,
            table_db,
            temp,
            if_not_exists,
            timing,
            event,
            table,
            when,
            body,
        }))
    }

    /// The result columns of a SELECT or a RETURNING clause.
    fn result_columns(&mut self) -> Result<Vec<ResultColumn>> {
        let mut columns = Vec::new();
        loop {
            if self.eat_op("*") {
                columns.push(ResultColumn::Star);
            } else if matches!(self.peek(), Tok::Word(_) | Tok::Quoted { .. })
                && matches!(self.peek_at(1), Tok::Op("."))
                && matches!(self.peek_at(2), Tok::Op("*"))
            {
                let t = self.ident()?;
                self.pos += 2;
                columns.push(ResultColumn::TableStar(t));
            } else {
                let start = self.toks[self.pos].start;
                let expr = self.expr()?;
                let text = self.sql[start..self.toks[self.pos - 1].end].to_string();
                let alias = self.opt_alias()?;
                columns.push(ResultColumn::Expr { expr, alias, text });
            }
            if !self.eat_op(",") {
                break;
            }
        }
        Ok(columns)
    }

    fn returning(&mut self) -> Result<Vec<ResultColumn>> {
        if self.eat_kw("RETURNING") {
            self.result_columns()
        } else {
            Ok(Vec::new())
        }
    }

    /// `SET col = expr, ...` (also `(a, b) = (x, y)` is not supported).
    fn set_list(&mut self) -> Result<Vec<(String, Expr)>> {
        let mut sets = Vec::new();
        loop {
            let col = self.ident()?;
            self.expect_op("=")?;
            sets.push((col, self.expr()?));
            if !self.eat_op(",") {
                break;
            }
        }
        Ok(sets)
    }

    fn indexed_columns(&mut self) -> Result<Vec<IndexedColumn>> {
        let mut cols = Vec::new();
        loop {
            let e = self.expr()?;
            let (name, collation, expr) = match e {
                Expr::Name {
                    table: None, name, ..
                } => (Some(name), None, None),
                Expr::Literal(Value::Text(s)) => (Some(s.to_string()), None, None),
                Expr::Collate { expr, collation } => match *expr {
                    Expr::Name {
                        table: None, name, ..
                    } => (Some(name), Some(collation), None),
                    other => (None, Some(collation), Some(other)),
                },
                other => (None, None, Some(other)),
            };
            let desc = if self.eat_kw("DESC") {
                true
            } else {
                self.eat_kw("ASC");
                false
            };
            cols.push(IndexedColumn {
                name,
                expr,
                collation,
                desc,
            });
            if !self.eat_op(",") {
                return Ok(cols);
            }
        }
    }

    /// `ON CONFLICT ROLLBACK | ABORT | FAIL | IGNORE | REPLACE` after a
    /// constraint.
    fn conflict_clause(&mut self) -> Result<Option<OnConflict>> {
        if !(self.is_kw("ON") && self.is_kw_at(1, "CONFLICT")) {
            return Ok(None);
        }
        self.pos += 2;
        Ok(Some(self.conflict_word()?))
    }

    fn conflict_word(&mut self) -> Result<OnConflict> {
        match self.advance() {
            Tok::Word(w) => match w.to_ascii_uppercase().as_str() {
                "REPLACE" => Ok(OnConflict::Replace),
                "IGNORE" => Ok(OnConflict::Ignore),
                "ABORT" => Ok(OnConflict::Abort),
                "FAIL" => Ok(OnConflict::Fail),
                "ROLLBACK" => Ok(OnConflict::Rollback),
                _ => Err(self.unexpected()),
            },
            _ => Err(self.unexpected()),
        }
    }

    /// The part of a foreign key after `REFERENCES`.
    fn references(&mut self, columns: Vec<String>) -> Result<ForeignKey> {
        let parent = self.ident()?;
        let mut parent_columns = Vec::new();
        if self.eat_op("(") {
            loop {
                parent_columns.push(self.ident()?);
                if !self.eat_op(",") {
                    break;
                }
            }
            self.expect_op(")")?;
        }
        let mut fk = ForeignKey {
            columns,
            parent,
            parent_columns,
            on_delete: FkAction::NoAction,
            on_update: FkAction::NoAction,
            deferred: false,
        };
        loop {
            if self.eat_kw("ON") {
                let delete = if self.eat_kw("DELETE") {
                    true
                } else {
                    self.expect_kw("UPDATE")?;
                    false
                };
                let action = if self.eat_kw("SET") {
                    if self.eat_kw("NULL") {
                        FkAction::SetNull
                    } else {
                        self.expect_kw("DEFAULT")?;
                        FkAction::SetDefault
                    }
                } else if self.eat_kw("CASCADE") {
                    FkAction::Cascade
                } else if self.eat_kw("RESTRICT") {
                    FkAction::Restrict
                } else {
                    self.expect_kw("NO")?;
                    self.expect_kw("ACTION")?;
                    FkAction::NoAction
                };
                if delete {
                    fk.on_delete = action;
                } else {
                    fk.on_update = action;
                }
            } else if self.eat_kw("MATCH") {
                self.ident()?;
            } else if self.is_kw("DEFERRABLE")
                || (self.is_kw("NOT") && self.is_kw_at(1, "DEFERRABLE"))
            {
                let not = self.eat_kw("NOT");
                self.expect_kw("DEFERRABLE")?;
                let mut deferred = false;
                if self.eat_kw("INITIALLY") {
                    if self.eat_kw("DEFERRED") {
                        deferred = true;
                    } else {
                        self.expect_kw("IMMEDIATE")?;
                    }
                }
                fk.deferred = deferred && !not;
            } else {
                return Ok(fk);
            }
        }
    }

    fn type_name(&mut self) -> Result<String> {
        let mut parts: Vec<String> = Vec::new();
        const STOP: &[&str] = &["GENERATED", "AS"];
        while let Tok::Word(w) = self.peek() {
            if is_reserved(w) || STOP.iter().any(|s| w.eq_ignore_ascii_case(s)) {
                break;
            }
            parts.push(w.clone());
            self.pos += 1;
        }
        let mut name = parts.join(" ");
        if !parts.is_empty() && self.is_op("(") {
            let start = self.toks[self.pos].start;
            while !self.eat_op(")") {
                if self.at_eof() {
                    return Err(self.unexpected());
                }
                self.pos += 1;
            }
            name.push_str(&self.sql[start..self.toks[self.pos - 1].end]);
        }
        Ok(name)
    }

    fn create_table_body(&mut self, name: String, temp: bool, if_not_exists: bool) -> Result<Stmt> {
        let mut ct = CreateTable {
            name,
            db: None,
            strict: false,
            temp,
            if_not_exists,
            columns: Vec::new(),
            constraints: Vec::new(),
            without_rowid: false,
            as_select: None,
        };
        if self.eat_kw("AS") {
            ct.as_select = Some(Box::new(self.select()?));
            return Ok(Stmt::CreateTable(ct));
        }
        self.expect_op("(")?;
        loop {
            let table_constraint = self.is_kw("CONSTRAINT")
                || self.is_kw("PRIMARY")
                || self.is_kw("UNIQUE")
                || self.is_kw("CHECK")
                || self.is_kw("FOREIGN");
            if table_constraint && !ct.columns.is_empty() {
                let mut cname = None;
                if self.eat_kw("CONSTRAINT") {
                    cname = Some(self.ident()?);
                }
                if self.eat_kw("PRIMARY") {
                    self.expect_kw("KEY")?;
                    self.expect_op("(")?;
                    let cols = self.indexed_columns()?;
                    self.eat_kw("AUTOINCREMENT");
                    self.expect_op(")")?;
                    let oc = self.conflict_clause()?;
                    ct.constraints.push(TableConstraint::PrimaryKey(cols, oc));
                } else if self.eat_kw("UNIQUE") {
                    self.expect_op("(")?;
                    let cols = self.indexed_columns()?;
                    self.expect_op(")")?;
                    let oc = self.conflict_clause()?;
                    ct.constraints.push(TableConstraint::Unique(cols, oc));
                } else if self.eat_kw("CHECK") {
                    let check = self.check_body(cname)?;
                    self.conflict_clause()?;
                    ct.constraints.push(TableConstraint::Check(check));
                } else if self.eat_kw("FOREIGN") {
                    self.expect_kw("KEY")?;
                    self.expect_op("(")?;
                    let mut cols = Vec::new();
                    loop {
                        cols.push(self.ident()?);
                        if !self.eat_op(",") {
                            break;
                        }
                    }
                    self.expect_op(")")?;
                    self.expect_kw("REFERENCES")?;
                    let fk = self.references(cols)?;
                    ct.constraints.push(TableConstraint::ForeignKey(fk));
                } else {
                    return Err(self.unexpected());
                }
            } else {
                ct.columns.push(self.column_def()?);
            }
            if !self.eat_op(",") {
                break;
            }
        }
        self.expect_op(")")?;
        loop {
            if self.eat_kw("WITHOUT") {
                match self.advance() {
                    Tok::Word(w) if w.eq_ignore_ascii_case("ROWID") => ct.without_rowid = true,
                    _ => return Err(self.unexpected()),
                }
            } else if self.eat_kw("STRICT") {
                ct.strict = true;
            } else {
                break;
            }
            if !self.eat_op(",") {
                break;
            }
        }
        Ok(Stmt::CreateTable(ct))
    }

    fn column_def(&mut self) -> Result<ColumnDef> {
        let name = self.ident()?;
        let type_name = self.type_name()?;
        let mut col = ColumnDef {
            name,
            type_name,
            primary_key: false,
            pk_desc: false,
            autoincrement: false,
            not_null: false,
            unique: false,
            default: None,
            default_text: None,
            collation: None,
            generated: None,
            pk_conflict: None,
            not_null_conflict: None,
            unique_conflict: None,
            checks: Vec::new(),
            references: Vec::new(),
        };
        loop {
            let mut cname = None;
            if self.eat_kw("CONSTRAINT") {
                cname = Some(self.ident()?);
            }
            if self.eat_kw("PRIMARY") {
                self.expect_kw("KEY")?;
                col.primary_key = true;
                if self.eat_kw("DESC") {
                    col.pk_desc = true;
                } else {
                    self.eat_kw("ASC");
                }
                col.pk_conflict = self.conflict_clause()?;
                col.autoincrement = self.eat_kw("AUTOINCREMENT");
            } else if self.eat_kw("NOT") {
                self.expect_kw("NULL")?;
                col.not_null = true;
                col.not_null_conflict = self.conflict_clause()?;
            } else if self.eat_kw("NULL") {
                self.conflict_clause()?;
            } else if self.eat_kw("UNIQUE") {
                col.unique = true;
                col.unique_conflict = self.conflict_clause()?;
            } else if self.eat_kw("CHECK") {
                let check = self.check_body(cname)?;
                col.checks.push(check);
            } else if self.eat_kw("DEFAULT") {
                let paren = self.eat_op("(");
                let start = self.toks[self.pos].start;
                let e = if paren {
                    self.expr()?
                } else {
                    self.expr_bp(12)?
                };
                let end = if paren {
                    self.toks[self.pos].start
                } else {
                    self.toks[self.pos - 1].end
                };
                if paren {
                    self.expect_op(")")?;
                }
                col.default_text = Some(self.sql[start..end].trim().to_string());
                col.default = Some(e);
            } else if self.eat_kw("COLLATE") {
                col.collation = Some(self.ident()?);
            } else if self.eat_kw("REFERENCES") {
                let fk = self.references(vec![col.name.clone()])?;
                col.references.push(fk);
            } else if self.is_kw("GENERATED") || self.is_kw("AS") {
                if self.eat_kw("GENERATED") {
                    self.expect_kw("ALWAYS")?;
                }
                self.expect_kw("AS")?;
                self.expect_op("(")?;
                let expr = self.expr()?;
                self.expect_op(")")?;
                let stored = self.eat_kw("STORED");
                if !stored {
                    self.eat_kw("VIRTUAL");
                }
                col.generated = Some(Generated { expr, stored });
            } else {
                return Ok(col);
            }
        }
    }

    fn on_conflict(&mut self) -> Result<OnConflict> {
        if !self.eat_kw("OR") {
            return Ok(OnConflict::Default);
        }
        self.conflict_word()
    }

    fn insert(&mut self) -> Result<Stmt> {
        let on_conflict = if self.eat_kw("REPLACE") {
            OnConflict::Replace
        } else {
            self.expect_kw("INSERT")?;
            self.on_conflict()?
        };
        self.expect_kw("INTO")?;
        let (db, table) = self.qualified()?;
        if self.eat_kw("AS") {
            self.ident()?;
        }
        let mut columns = Vec::new();
        if self.eat_op("(") {
            loop {
                columns.push(self.ident()?);
                if !self.eat_op(",") {
                    break;
                }
            }
            self.expect_op(")")?;
        }
        let source = if self.eat_kw("DEFAULT") {
            self.expect_kw("VALUES")?;
            InsertSource::DefaultValues
        } else {
            InsertSource::Select(Box::new(self.select()?))
        };
        let mut upsert = Vec::new();
        while self.eat_kw("ON") {
            self.expect_kw("CONFLICT")?;
            let mut target = Vec::new();
            if self.eat_op("(") {
                for c in self.indexed_columns()? {
                    match c.name {
                        Some(n) if c.collation.is_none() => target.push(n),
                        _ => {
                            return self
                                .unsupported("an ON CONFLICT target with expressions or COLLATE")
                        }
                    }
                }
                self.expect_op(")")?;
                if self.eat_kw("WHERE") {
                    return self.unsupported("an ON CONFLICT target with WHERE (partial indexes)");
                }
            }
            self.expect_kw("DO")?;
            let action = if self.eat_kw("NOTHING") {
                UpsertAction::Nothing
            } else {
                self.expect_kw("UPDATE")?;
                self.expect_kw("SET")?;
                let sets = self.set_list()?;
                let where_ = if self.eat_kw("WHERE") {
                    Some(self.expr()?)
                } else {
                    None
                };
                UpsertAction::Update { sets, where_ }
            };
            upsert.push(Upsert { target, action });
        }
        let returning = self.returning()?;
        Ok(Stmt::Insert(Insert {
            db,
            table,
            upsert,
            returning,
            columns,
            source,
            on_conflict,
        }))
    }

    fn update(&mut self) -> Result<Stmt> {
        let on_conflict = self.on_conflict()?;
        let (db, table) = self.qualified()?;
        let alias = if self.eat_kw("AS") {
            Some(self.ident()?)
        } else {
            None
        };
        self.expect_kw("SET")?;
        let sets = self.set_list()?;
        let from = if self.eat_kw("FROM") {
            self.parse_from_list()?
        } else {
            Vec::new()
        };
        let where_ = if self.eat_kw("WHERE") {
            Some(self.expr()?)
        } else {
            None
        };
        let returning = self.returning()?;
        Ok(Stmt::Update(Update {
            db,
            table,
            alias,
            with: Vec::new(),
            from,
            returning,
            sets,
            where_,
            on_conflict,
        }))
    }

    // ---------------------------------------------------------------- SELECT

    /// `WITH [RECURSIVE] name [(cols)] AS (select), ...`, if present.
    fn with_clause(&mut self) -> Result<Vec<Cte>> {
        let mut with = Vec::new();
        if self.eat_kw("WITH") {
            let recursive = self.eat_kw("RECURSIVE");
            loop {
                let name = self.ident()?;
                let mut columns = Vec::new();
                if self.eat_op("(") {
                    loop {
                        columns.push(self.ident()?);
                        if !self.eat_op(",") {
                            break;
                        }
                    }
                    self.expect_op(")")?;
                }
                self.expect_kw("AS")?;
                if self.eat_kw("NOT") {
                    self.expect_kw("MATERIALIZED")?;
                } else {
                    self.eat_kw("MATERIALIZED");
                }
                self.expect_op("(")?;
                let select = self.select()?;
                self.expect_op(")")?;
                with.push(Cte {
                    name,
                    columns,
                    select,
                    recursive,
                });
                if !self.eat_op(",") {
                    break;
                }
            }
        }
        Ok(with)
    }

    pub fn select(&mut self) -> Result<Select> {
        self.depth += 1;
        if self.depth > 200 {
            return Err(Error::Parse("statement is nested too deeply".into()));
        }
        let with = self.with_clause()?;
        let mut body = self.select_term()?;
        let mut terms = 1;
        loop {
            let op = if self.eat_kw("UNION") {
                if self.eat_kw("ALL") {
                    CompoundOp::UnionAll
                } else {
                    CompoundOp::Union
                }
            } else if self.eat_kw("INTERSECT") {
                CompoundOp::Intersect
            } else if self.eat_kw("EXCEPT") {
                CompoundOp::Except
            } else {
                break;
            };
            // SQLite's SQLITE_MAX_COMPOUND_SELECT: past it the plan's
            // recursion could run out of stack (in the playground too).
            terms += 1;
            if terms > 500 {
                return Err(Error::Parse("too many terms in compound SELECT".into()));
            }
            let right = self.select_term()?;
            body = SelectBody::Compound {
                op,
                left: Box::new(body),
                right: Box::new(right),
            };
        }
        let order_by = if self.eat_kw("ORDER") {
            self.expect_kw("BY")?;
            self.order_terms()?
        } else {
            Vec::new()
        };
        let (mut limit, mut offset) = (None, None);
        if self.eat_kw("LIMIT") {
            let first = self.expr()?;
            if self.eat_kw("OFFSET") {
                offset = Some(self.expr()?);
                limit = Some(first);
            } else if self.eat_op(",") {
                limit = Some(self.expr()?);
                offset = Some(first);
            } else {
                limit = Some(first);
            }
        }
        self.depth -= 1;
        Ok(Select {
            with,
            body,
            order_by,
            limit,
            offset,
        })
    }

    fn select_term(&mut self) -> Result<SelectBody> {
        if self.eat_kw("VALUES") {
            let mut rows = Vec::new();
            loop {
                self.expect_op("(")?;
                let mut row = Vec::new();
                loop {
                    row.push(self.expr()?);
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.expect_op(")")?;
                rows.push(row);
                if !self.eat_op(",") {
                    break;
                }
            }
            return Ok(SelectBody::Values(rows));
        }
        self.expect_kw("SELECT")?;
        let distinct = if self.eat_kw("DISTINCT") {
            true
        } else {
            self.eat_kw("ALL");
            false
        };
        let columns = self.result_columns()?;
        let from = if self.eat_kw("FROM") {
            self.parse_from_list()?
        } else {
            Vec::new()
        };
        let where_ = if self.eat_kw("WHERE") {
            Some(self.expr()?)
        } else {
            None
        };
        let mut group_by = Vec::new();
        if self.eat_kw("GROUP") {
            self.expect_kw("BY")?;
            loop {
                group_by.push(self.expr()?);
                if !self.eat_op(",") {
                    break;
                }
            }
        }
        let having = if self.eat_kw("HAVING") {
            Some(self.expr()?)
        } else {
            None
        };
        let mut windows = Vec::new();
        if self.eat_kw("WINDOW") {
            loop {
                let name = self.ident()?;
                self.expect_kw("AS")?;
                windows.push((name, self.window_spec()?));
                if !self.eat_op(",") {
                    break;
                }
            }
        }
        Ok(SelectBody::Core(Box::new(SelectCore {
            distinct,
            columns,
            from,
            where_,
            group_by,
            having,
            windows,
        })))
    }

    fn parse_from_list(&mut self) -> Result<Vec<FromItem>> {
        let mut items = vec![self.parse_from_item(JoinKind::Inner, false)?];
        loop {
            if self.eat_op(",") {
                items.push(self.parse_from_item(JoinKind::Inner, false)?);
                continue;
            }
            let save = self.pos;
            let natural = self.eat_kw("NATURAL");
            let kind = if self.eat_kw("LEFT") {
                self.eat_kw("OUTER");
                JoinKind::Left
            } else if self.eat_kw("RIGHT") {
                self.eat_kw("OUTER");
                JoinKind::Right
            } else if self.eat_kw("FULL") {
                self.eat_kw("OUTER");
                JoinKind::Full
            } else {
                let _ = self.eat_kw("INNER") || self.eat_kw("CROSS");
                JoinKind::Inner
            };
            if !self.eat_kw("JOIN") {
                self.pos = save;
                return Ok(items);
            }
            let mut item = self.parse_from_item(kind, natural)?;
            if self.eat_kw("ON") {
                item.on = Some(self.expr()?);
            } else if self.eat_kw("USING") {
                self.expect_op("(")?;
                loop {
                    item.using.push(self.ident()?);
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.expect_op(")")?;
            }
            items.push(item);
        }
    }

    fn parse_from_item(&mut self, join: JoinKind, natural: bool) -> Result<FromItem> {
        let source = if self.eat_op("(") {
            let s = if self.is_kw("SELECT") || self.is_kw("VALUES") || self.is_kw("WITH") {
                TableSource::Subquery(Box::new(self.select()?))
            } else {
                TableSource::Nested(self.parse_from_list()?)
            };
            self.expect_op(")")?;
            s
        } else {
            let first = self.ident()?;
            let (schema, name) = if self.eat_op(".") {
                (Some(first), self.ident()?)
            } else {
                (None, first)
            };
            if self.eat_op("(") {
                let mut args = Vec::new();
                if !self.is_op(")") {
                    loop {
                        args.push(self.expr()?);
                        if !self.eat_op(",") {
                            break;
                        }
                    }
                }
                self.expect_op(")")?;
                let alias = self.opt_alias()?;
                return Ok(FromItem {
                    join,
                    natural,
                    source: TableSource::Function {
                        name: name.to_ascii_lowercase(),
                        args,
                    },
                    alias,
                    on: None,
                    using: Vec::new(),
                    indexed: Indexed::Any,
                });
            }
            TableSource::Table { schema, name }
        };
        let alias = self.opt_alias()?;
        let mut indexed = Indexed::Any;
        if self.eat_kw("INDEXED") {
            self.expect_kw("BY")?;
            indexed = Indexed::By(self.ident()?);
        } else if self.is_kw("NOT") && self.is_kw_at(1, "INDEXED") {
            self.pos += 2;
            indexed = Indexed::No;
        }
        Ok(FromItem {
            join,
            natural,
            source,
            alias,
            on: None,
            using: Vec::new(),
            indexed,
        })
    }

    // ---------------------------------------------------------------- expressions

    pub fn expr(&mut self) -> Result<Expr> {
        let e = self.expr_bp(0)?;
        // `a + b + c + ...` and other operator chains are parsed in a loop,
        // so only the tree's height stops them overflowing the stack later
        // (the browser build has a small stack). SQLite's limit.
        if taller_than(&e, MAX_EXPR_HEIGHT) {
            return Err(Error::Parse(format!(
                "expression tree is too large (maximum depth {MAX_EXPR_HEIGHT})"
            )));
        }
        Ok(e)
    }

    /// Precedence of the infix operator at the cursor, if there is one.
    fn infix_prec(&self) -> Option<u8> {
        Some(match self.peek() {
            Tok::Op(op) => match *op {
                "=" | "==" | "!=" | "<>" => 4,
                "<" | "<=" | ">" | ">=" => 5,
                "&" | "|" | "<<" | ">>" => 7,
                "+" | "-" => 8,
                "*" | "/" | "%" => 9,
                "||" => 10,
                "->" | "->>" => 10,
                _ => return None,
            },
            Tok::Word(w) => match w.to_ascii_uppercase().as_str() {
                "OR" => 1,
                "AND" => 2,
                "IS" | "IN" | "LIKE" | "GLOB" | "MATCH" | "REGEXP" | "BETWEEN" | "ISNULL"
                | "NOTNULL" => 4,
                "NOT" => match self.peek_at(1) {
                    Tok::Word(n)
                        if ["IN", "LIKE", "GLOB", "MATCH", "REGEXP", "BETWEEN", "NULL"]
                            .iter()
                            .any(|k| n.eq_ignore_ascii_case(k)) =>
                    {
                        4
                    }
                    _ => return None,
                },
                "COLLATE" => 11,
                _ => return None,
            },
            _ => return None,
        })
    }

    fn expr_bp(&mut self, min: u8) -> Result<Expr> {
        self.depth += 1;
        if self.depth > 200 {
            return Err(Error::Parse("expression is nested too deeply".into()));
        }
        let start = self.pos;
        let mut lhs = self.prefix()?;
        while let Some(prec) = self.infix_prec() {
            if prec < min {
                break;
            }
            lhs = self.infix(lhs, prec, start)?;
        }
        self.depth -= 1;
        Ok(lhs)
    }

    /// Whether tokens `from..to` are what SQLite marks EP_IsFalse: an
    /// integer literal 0, or an AND it already folded to 0, maybe in
    /// parentheses (`+0` and `-0` are not).
    fn bare_zero(&self, mut from: usize, mut to: usize, e: &Expr) -> bool {
        if *e != Expr::Literal(Value::Int(0)) {
            return false;
        }
        while to > from + 1
            && matches!(self.toks[from].tok, Tok::Op("("))
            && matches!(self.toks[to - 1].tok, Tok::Op(")"))
        {
            from += 1;
            to -= 1;
        }
        (to == from + 1 && matches!(self.toks[from].tok, Tok::Num(_)))
            || self.folded_and.contains(&(from, to))
    }

    fn infix(&mut self, lhs: Expr, prec: u8, lhs_start: usize) -> Result<Expr> {
        let op_pos = self.pos;
        let tok = self.advance();
        let lhs = Box::new(lhs);
        if let Tok::Op(op) = tok {
            let bop = match op {
                "=" | "==" => BinaryOp::Eq,
                "!=" | "<>" => BinaryOp::Ne,
                "<" => BinaryOp::Lt,
                "<=" => BinaryOp::Le,
                ">" => BinaryOp::Gt,
                ">=" => BinaryOp::Ge,
                "&" => BinaryOp::BitAnd,
                "|" => BinaryOp::BitOr,
                "<<" => BinaryOp::Shl,
                ">>" => BinaryOp::Shr,
                "+" => BinaryOp::Add,
                "-" => BinaryOp::Sub,
                "*" => BinaryOp::Mul,
                "/" => BinaryOp::Div,
                "%" => BinaryOp::Rem,
                "||" => BinaryOp::Concat,
                "->" | "->>" => {
                    let rhs = self.expr_bp(prec + 1)?;
                    return Ok(Expr::Function {
                        name: op.to_string(),
                        args: vec![*lhs, rhs],
                        distinct: false,
                        star: false,
                        filter: None,
                        over: None,
                    });
                }
                _ => return Err(self.unexpected()),
            };
            let rhs = self.expr_bp(prec + 1)?;
            return Ok(Expr::Binary(bop, lhs, Box::new(rhs)));
        }
        let Tok::Word(word) = tok else { unreachable!() };
        let mut kw = word.to_ascii_uppercase();
        let mut negated = false;
        if kw == "NOT" {
            negated = true;
            kw = match self.advance() {
                Tok::Word(w) => w.to_ascii_uppercase(),
                _ => unreachable!(),
            };
        }
        match kw.as_str() {
            "OR" => Ok(Expr::Binary(
                BinaryOp::Or,
                lhs,
                Box::new(self.expr_bp(prec + 1)?),
            )),
            "AND" => {
                let rhs_start = self.pos;
                let rhs = self.expr_bp(prec + 1)?;
                // SQLite's parser (sqlite3ExprAnd) replaces `X AND 0` and
                // `0 AND X` with the literal 0 before names are resolved, so
                // X may even name a column that does not exist.
                if self.bare_zero(lhs_start, op_pos, &lhs)
                    || self.bare_zero(rhs_start, self.pos, &rhs)
                {
                    self.folded_and.push((lhs_start, self.pos));
                    return Ok(Expr::Literal(Value::Int(0)));
                }
                Ok(Expr::Binary(BinaryOp::And, lhs, Box::new(rhs)))
            }
            "COLLATE" => Ok(Expr::Collate {
                expr: lhs,
                collation: self.ident()?,
            }),
            "ISNULL" => Ok(Expr::IsNull {
                expr: lhs,
                negated: false,
            }),
            "NOTNULL" | "NULL" => Ok(Expr::IsNull {
                expr: lhs,
                negated: true,
            }),
            "IS" => {
                let mut not = self.eat_kw("NOT");
                if self.is_kw("DISTINCT") && self.is_kw_at(1, "FROM") {
                    self.pos += 2;
                    not = !not;
                }
                let rhs = self.expr_bp(prec + 1)?;
                if rhs == Expr::Literal(Value::Null) {
                    return Ok(Expr::IsNull {
                        expr: lhs,
                        negated: not,
                    });
                }
                let op = if not { BinaryOp::IsNot } else { BinaryOp::Is };
                Ok(Expr::Binary(op, lhs, Box::new(rhs)))
            }
            "BETWEEN" => {
                let lo = self.expr_bp(prec + 1)?;
                self.expect_kw("AND")?;
                let hi = self.expr_bp(prec + 1)?;
                Ok(Expr::Between {
                    expr: lhs,
                    lo: Box::new(lo),
                    hi: Box::new(hi),
                    negated,
                })
            }
            "IN" => {
                if self.eat_op("(") {
                    if self.is_kw("SELECT") || self.is_kw("VALUES") || self.is_kw("WITH") {
                        let select = Box::new(self.select()?);
                        self.expect_op(")")?;
                        return Ok(Expr::InSelect {
                            expr: lhs,
                            select,
                            negated,
                        });
                    }
                    let mut list = Vec::new();
                    if !self.is_op(")") {
                        loop {
                            list.push(self.expr()?);
                            if !self.eat_op(",") {
                                break;
                            }
                        }
                    }
                    self.expect_op(")")?;
                    return Ok(Expr::InList {
                        expr: lhs,
                        list,
                        negated,
                    });
                }
                let table = self.qualified_name()?;
                Ok(Expr::InTable {
                    expr: lhs,
                    table,
                    negated,
                })
            }
            "LIKE" | "GLOB" | "MATCH" | "REGEXP" => {
                let op = match kw.as_str() {
                    "LIKE" => LikeOp::Like,
                    "GLOB" => LikeOp::Glob,
                    "MATCH" => LikeOp::Match,
                    _ => LikeOp::Regexp,
                };
                let pattern = Box::new(self.expr_bp(prec + 1)?);
                let escape = if self.eat_kw("ESCAPE") {
                    Some(Box::new(self.expr_bp(prec + 1)?))
                } else {
                    None
                };
                Ok(Expr::Like {
                    op,
                    expr: lhs,
                    pattern,
                    escape,
                    negated,
                })
            }
            _ => unreachable!(),
        }
    }

    fn number(text: &str) -> Value {
        if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            return Value::Int(u64::from_str_radix(hex, 16).unwrap_or(0) as i64);
        }
        if !text.contains(['.', 'e', 'E']) {
            if let Ok(i) = text.parse::<i64>() {
                return Value::Int(i);
            }
        }
        Value::Real(crate::fp::atof(text))
    }

    fn prefix(&mut self) -> Result<Expr> {
        let at = self.pos;
        let tok = self.advance();
        match tok {
            Tok::Num(n) => Ok(Expr::Literal(Self::number(&n))),
            Tok::Str(s) => Ok(Expr::Literal(Value::text(s))),
            Tok::Blob(b) => Ok(Expr::Literal(Value::blob(b))),
            Tok::Param(text) => {
                let (index, name) = if text == "?" {
                    self.param_max += 1;
                    (self.param_max, None)
                } else if let Some(n) = text.strip_prefix('?') {
                    let n: usize = n
                        .parse()
                        .ok()
                        .filter(|n| (1..=32766).contains(n))
                        .ok_or_else(|| {
                            Error::Parse("variable number must be between ?1 and ?32766".into())
                        })?;
                    self.param_max = self.param_max.max(n);
                    (n, None)
                } else if let Some((_, n)) = self.param_names.iter().find(|(t, _)| *t == text) {
                    (*n, Some(text))
                } else {
                    self.param_max += 1;
                    self.param_names.push((text.clone(), self.param_max));
                    (self.param_max, Some(text))
                };
                Ok(Expr::Param { index, name })
            }
            Tok::Op("(") => {
                if self.is_kw("SELECT") || self.is_kw("VALUES") || self.is_kw("WITH") {
                    let s = self.select()?;
                    self.expect_op(")")?;
                    return Ok(Expr::Subquery(Box::new(s)));
                }
                let e = self.expr()?;
                if self.is_op(",") {
                    return self.unsupported("row values");
                }
                self.expect_op(")")?;
                Ok(e)
            }
            Tok::Op("-") => {
                // Fold the sign into numeric literals so that
                // -9223372036854775808 stays an integer.
                if let Tok::Num(n) = self.peek() {
                    if n == "9223372036854775808" {
                        self.pos += 1;
                        return Ok(Expr::Literal(Value::Int(i64::MIN)));
                    }
                }
                let e = self.expr_bp(12)?;
                Ok(match e {
                    Expr::Literal(Value::Int(i)) if i != i64::MIN => Expr::Literal(Value::Int(-i)),
                    Expr::Literal(Value::Real(r)) => Expr::Literal(Value::Real(-r)),
                    e => Expr::Unary(UnaryOp::Neg, Box::new(e)),
                })
            }
            Tok::Op("+") => Ok(Expr::Unary(UnaryOp::Pos, Box::new(self.expr_bp(12)?))),
            Tok::Op("~") => Ok(Expr::Unary(UnaryOp::BitNot, Box::new(self.expr_bp(12)?))),
            Tok::Quoted { name, dq } => self.name_tail(name, dq),
            Tok::Word(w) => {
                let up = w.to_ascii_uppercase();
                match up.as_str() {
                    "NOT" => {
                        if self.is_kw("EXISTS") {
                            self.pos += 1;
                            let e = self.exists()?;
                            return Ok(Expr::Unary(UnaryOp::Not, Box::new(e)));
                        }
                        return Ok(Expr::Unary(UnaryOp::Not, Box::new(self.expr_bp(4)?)));
                    }
                    "EXISTS" => return self.exists(),
                    "RAISE" if self.is_op("(") => {
                        self.expect_op("(")?;
                        let kind = self.ident()?.to_ascii_uppercase();
                        if !["IGNORE", "ROLLBACK", "ABORT", "FAIL"].contains(&kind.as_str()) {
                            return Err(Error::Parse(format!("near \"{kind}\": syntax error")));
                        }
                        let msg = if kind != "IGNORE" {
                            // As in SQLite, the message is a string literal.
                            self.expect_op(",")?;
                            match self.peek().clone() {
                                Tok::Str(m) => {
                                    self.pos += 1;
                                    Expr::Literal(Value::text(m))
                                }
                                _ => return Err(self.unexpected()),
                            }
                        } else {
                            Expr::Literal(Value::Null)
                        };
                        self.expect_op(")")?;
                        return Ok(Expr::Function {
                            name: "raise".into(),
                            args: vec![Expr::Literal(Value::text(kind)), msg],
                            distinct: false,
                            star: false,
                            filter: None,
                            over: None,
                        });
                    }
                    "NULL" => return Ok(Expr::Literal(Value::Null)),
                    "CASE" => return self.case(),
                    "CAST" => {
                        self.expect_op("(")?;
                        let expr = Box::new(self.expr()?);
                        self.expect_kw("AS")?;
                        let type_name = self.type_name()?;
                        self.expect_op(")")?;
                        return Ok(Expr::Cast { expr, type_name });
                    }
                    "TRUE" if !self.is_op("(") && !self.is_op(".") => {
                        return Ok(Expr::Literal(Value::Int(1)))
                    }
                    "FALSE" if !self.is_op("(") && !self.is_op(".") => {
                        return Ok(Expr::Literal(Value::Int(0)))
                    }
                    "CURRENT_DATE" | "CURRENT_TIME" | "CURRENT_TIMESTAMP" if !self.is_op("(") => {
                        return Ok(Expr::Function {
                            name: up.to_ascii_lowercase(),
                            args: Vec::new(),
                            distinct: false,
                            star: false,
                            filter: None,
                            over: None,
                        });
                    }
                    _ => {}
                }
                if self.is_op("(") {
                    return self.function(w);
                }
                if is_reserved(&w) {
                    self.pos = at;
                    return Err(self.unexpected());
                }
                self.name_tail(w, false)
            }
            _ => {
                self.pos = at;
                Err(self.unexpected())
            }
        }
    }

    fn name_tail(&mut self, first: String, dq: bool) -> Result<Expr> {
        if !self.eat_op(".") {
            return Ok(Expr::Name {
                table: None,
                name: first,
                dq,
            });
        }
        let second = self.ident()?;
        if self.eat_op(".") {
            // schema.table.column
            let third = self.ident()?;
            return Ok(Expr::Name {
                table: Some(second),
                name: third,
                dq: false,
            });
        }
        Ok(Expr::Name {
            table: Some(first),
            name: second,
            dq: false,
        })
    }

    fn exists(&mut self) -> Result<Expr> {
        self.expect_op("(")?;
        let s = self.select()?;
        self.expect_op(")")?;
        Ok(Expr::Exists(Box::new(s)))
    }

    fn case(&mut self) -> Result<Expr> {
        let operand = if self.is_kw("WHEN") {
            None
        } else {
            Some(Box::new(self.expr()?))
        };
        let mut whens = Vec::new();
        while self.eat_kw("WHEN") {
            let w = self.expr()?;
            self.expect_kw("THEN")?;
            whens.push((w, self.expr()?));
        }
        if whens.is_empty() {
            return Err(self.unexpected());
        }
        let else_ = if self.eat_kw("ELSE") {
            Some(Box::new(self.expr()?))
        } else {
            None
        };
        self.expect_kw("END")?;
        Ok(Expr::Case {
            operand,
            whens,
            else_,
        })
    }

    /// `expr [ASC|DESC] [NULLS FIRST|LAST], ...` after ORDER BY.
    fn order_terms(&mut self) -> Result<Vec<OrderTerm>> {
        let mut order_by = Vec::new();
        loop {
            let expr = self.expr()?;
            let desc = if self.eat_kw("DESC") {
                true
            } else {
                self.eat_kw("ASC");
                false
            };
            let nulls_first = if self.eat_kw("NULLS") {
                if self.eat_kw("FIRST") {
                    Some(true)
                } else {
                    self.expect_kw("LAST")?;
                    Some(false)
                }
            } else {
                None
            };
            order_by.push(OrderTerm {
                expr,
                desc,
                nulls_first,
            });
            if !self.eat_op(",") {
                return Ok(order_by);
            }
        }
    }

    /// The parenthesised part of `OVER (...)` or `WINDOW w AS (...)`.
    fn window_spec(&mut self) -> Result<WindowSpec> {
        self.expect_op("(")?;
        let mut spec = WindowSpec::default();
        if let Tok::Word(w) = self.peek() {
            let w = w.to_ascii_uppercase();
            if !matches!(
                w.as_str(),
                "PARTITION" | "ORDER" | "ROWS" | "RANGE" | "GROUPS"
            ) {
                spec.base = Some(self.ident()?);
            }
        }
        if self.eat_kw("PARTITION") {
            self.expect_kw("BY")?;
            loop {
                spec.partition.push(self.expr()?);
                if !self.eat_op(",") {
                    break;
                }
            }
        }
        if self.eat_kw("ORDER") {
            self.expect_kw("BY")?;
            spec.order = self.order_terms()?;
        }
        let units = if self.eat_kw("ROWS") {
            Some(FrameUnits::Rows)
        } else if self.eat_kw("RANGE") {
            Some(FrameUnits::Range)
        } else if self.eat_kw("GROUPS") {
            Some(FrameUnits::Groups)
        } else {
            None
        };
        if let Some(units) = units {
            let (start, end) = if self.eat_kw("BETWEEN") {
                let start = self.frame_bound()?;
                self.expect_kw("AND")?;
                (start, self.frame_bound()?)
            } else {
                (self.frame_bound()?, FrameBound::CurrentRow)
            };
            let exclude = if !self.eat_kw("EXCLUDE") {
                Exclude::NoOthers
            } else if self.eat_kw("NO") {
                self.expect_kw("OTHERS")?;
                Exclude::NoOthers
            } else if self.eat_kw("CURRENT") {
                self.expect_kw("ROW")?;
                Exclude::CurrentRow
            } else if self.eat_kw("GROUP") {
                Exclude::Group
            } else {
                self.expect_kw("TIES")?;
                Exclude::Ties
            };
            spec.frame = Some(Frame {
                units,
                start,
                end,
                exclude,
            });
        }
        self.expect_op(")")?;
        Ok(spec)
    }

    fn frame_bound(&mut self) -> Result<FrameBound> {
        if self.eat_kw("UNBOUNDED") {
            if self.eat_kw("PRECEDING") {
                return Ok(FrameBound::UnboundedPreceding);
            }
            self.expect_kw("FOLLOWING")?;
            return Ok(FrameBound::UnboundedFollowing);
        }
        if self.eat_kw("CURRENT") {
            self.expect_kw("ROW")?;
            return Ok(FrameBound::CurrentRow);
        }
        let e = self.expr()?;
        if self.eat_kw("PRECEDING") {
            Ok(FrameBound::Preceding(Box::new(e)))
        } else {
            self.expect_kw("FOLLOWING")?;
            Ok(FrameBound::Following(Box::new(e)))
        }
    }

    fn function(&mut self, name: String) -> Result<Expr> {
        self.expect_op("(")?;
        let mut args = Vec::new();
        let mut distinct = false;
        let mut star = false;
        if self.eat_op("*") {
            star = true;
        } else if !self.is_op(")") {
            if self.eat_kw("DISTINCT") {
                distinct = true;
            } else {
                self.eat_kw("ALL");
            }
            loop {
                args.push(self.expr()?);
                if !self.eat_op(",") {
                    break;
                }
            }
            if self.is_kw("ORDER") {
                return self.unsupported("ORDER BY inside an aggregate");
            }
        }
        self.expect_op(")")?;
        let mut filter = None;
        if self.is_kw("FILTER") && matches!(self.peek_at(1), Tok::Op("(")) {
            self.pos += 2;
            self.expect_kw("WHERE")?;
            filter = Some(Box::new(self.expr()?));
            self.expect_op(")")?;
        }
        let over = if self.eat_kw("OVER") {
            if self.is_op("(") {
                Some(Box::new(self.window_spec()?))
            } else {
                Some(Box::new(WindowSpec {
                    base: Some(self.ident()?),
                    ..Default::default()
                }))
            }
        } else {
            None
        };
        Ok(Expr::Function {
            name: name.to_ascii_lowercase(),
            args,
            distinct,
            star,
            filter,
            over,
        })
    }
}

/// SQLite's SQLITE_MAX_EXPR_DEPTH.
const MAX_EXPR_HEIGHT: usize = 1000;

/// Whether `e` is more than `max` levels tall. Recurses at most `max` deep.
fn taller_than(e: &Expr, max: usize) -> bool {
    if max == 0 {
        return true;
    }
    let mut tall = false;
    for_each_child(e, &mut |c| tall = tall || taller_than(c, max - 1));
    tall
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(sql: &str) -> Expr {
        parse_expr(sql).unwrap()
    }

    #[test]
    fn precedence() {
        assert_eq!(e("1 + 2 * 3"), e("1 + (2 * 3)"));
        assert_eq!(e("NOT a = b"), e("NOT (a = b)"));
        assert_eq!(e("a OR b AND c"), e("a OR (b AND c)"));
        assert_eq!(e("- a * b"), e("(-a) * b"));
        assert_eq!(e("a || b COLLATE nocase"), e("a || (b COLLATE nocase)"));
        assert_eq!(e("a = b < c"), e("a = (b < c)"));
        assert_eq!(e("a BETWEEN 1 AND 2 AND c"), e("(a BETWEEN 1 AND 2) AND c"));
        assert_eq!(e("a NOT IN (1,2) OR b"), e("(a NOT IN (1,2)) OR b"));
        assert_eq!(
            e("-9223372036854775808"),
            Expr::Literal(Value::Int(i64::MIN))
        );
        assert_eq!(e("a IS NOT NULL"), e("a NOTNULL"));
    }

    #[test]
    fn statements() {
        let v = parse_statements(
            "SELECT DISTINCT a AS x, t.*, count(*) FROM t LEFT JOIN u USING (id), (SELECT 1) s \
             WHERE a IN (SELECT b FROM u) GROUP BY 1 HAVING count(*) > 1 ORDER BY x DESC LIMIT 5 OFFSET 2; \
             CREATE TABLE IF NOT EXISTS t(a INTEGER PRIMARY KEY, b VARCHAR(10) NOT NULL DEFAULT 'x', \
               c REAL UNIQUE, CONSTRAINT k UNIQUE (b, c), FOREIGN KEY (b) REFERENCES u(id) ON DELETE CASCADE) WITHOUT ROWID; \
             CREATE UNIQUE INDEX i ON t(b COLLATE nocase DESC, c); \
             INSERT INTO t(a,b) VALUES (1,'x'),(2,'y'); UPDATE t SET b = b || 'z' WHERE a = 1; DELETE FROM t; \
             WITH c(n) AS (SELECT 1 UNION ALL SELECT 2) SELECT * FROM c; BEGIN; COMMIT; PRAGMA page_size = 1024;",
        )
        .unwrap();
        assert_eq!(v.len(), 10);
        match &v[1].0 {
            Stmt::CreateTable(ct) => {
                assert_eq!(ct.columns.len(), 3);
                assert_eq!(ct.columns[1].type_name, "VARCHAR(10)");
                assert!(ct.columns[1].not_null && ct.columns[2].unique && ct.without_rowid);
                assert_eq!(ct.constraints.len(), 2);
            }
            other => panic!("{other:?}"),
        }
        assert!(v[2].1.starts_with("CREATE UNIQUE INDEX"));
    }

    #[test]
    fn errors() {
        assert!(parse_one("SELECT FROM").is_err());
        assert!(parse_one("SELECT 1 +").is_err());
        assert!(parse_one("SELEC 1").is_err());
        assert!(parse_one("SELECT sum(x) OVER (ROWS 1 PRECEDING EXCLUDE TIES) FROM t").is_ok());
        assert!(parse_one("SELECT sum(x) OVER (ORDER BY y EXCLUDE TIES) FROM t").is_err());
        assert!(parse_one(
            "SELECT rank() OVER w, sum(x) OVER (w ROWS BETWEEN 1 PRECEDING AND 2 FOLLOWING) \
             FROM t WINDOW w AS (PARTITION BY a ORDER BY b DESC)"
        )
        .is_ok());
    }
}
