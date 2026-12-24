#!/usr/bin/env python3
"""Random foreign key workloads for scripts/fk-fuzz.sh.

Usage: fk-fuzz-gen.py SEED. Even seeds use one-column keys (an INTEGER
PRIMARY KEY, TEXT, UNIQUE or WITHOUT ROWID parent, a grandchild table, a
table that refers to itself, triggers on the child); odd seeds use
two-column keys under a random collation, with WITHOUT ROWID tables. Both
mix every ON DELETE / ON UPDATE action, deferred keys, OR IGNORE and OR
REPLACE, transactions, savepoints, defer_foreign_keys, DROP TABLE and
foreign_key_check.
"""
import random
import sys

ACTIONS = ["CASCADE", "SET NULL", "SET DEFAULT", "RESTRICT", "NO ACTION"]


def act(r):
    s = ""
    if r.random() < 0.65:
        s += " ON DELETE " + r.choice(ACTIONS)
    if r.random() < 0.65:
        s += " ON UPDATE " + r.choice(ACTIONS)
    if r.random() < 0.25:
        s += " DEFERRABLE INITIALLY DEFERRED"
    return s


def other(r, out, state):
    """A transaction, savepoint or pragma step."""
    x = r.random()
    if x < 0.4:
        if not state["txn"]:
            out.append("BEGIN;")
        else:
            out.append(r.choice(["COMMIT;", "ROLLBACK;", "COMMIT;"]))
        state["txn"] = not state["txn"]
    elif x < 0.55:
        out.append("PRAGMA defer_foreign_keys = ON;")
    elif x < 0.7:
        out.append("SAVEPOINT s;")
    elif x < 0.85:
        out.append(r.choice(["ROLLBACK TO s;", "RELEASE s;"]))
    else:
        out.append("PRAGMA foreign_key_check;")


def single(r):
    out = ["PRAGMA foreign_keys=ON;"]
    kind = r.choice(["ipk", "text", "unique", "wr"])
    out.append({
        "ipk": "CREATE TABLE p(id INTEGER PRIMARY KEY, v TEXT);",
        "text": "CREATE TABLE p(id TEXT PRIMARY KEY, v TEXT);",
        "unique": "CREATE TABLE p(k INTEGER PRIMARY KEY, id INT UNIQUE, v TEXT);",
        "wr": "CREATE TABLE p(id INT PRIMARY KEY, v TEXT) WITHOUT ROWID;",
    }[kind])
    dflt = r.choice(["NULL", "1", "2", "7"])
    out.append(f"CREATE TABLE c(cid INTEGER PRIMARY KEY, pid INT DEFAULT {dflt} "
               f"REFERENCES p(id){act(r)}, w TEXT);")
    tables = ["p", "c"]
    if r.random() < 0.5:
        out.append(f"CREATE TABLE g(gid INTEGER PRIMARY KEY, cref INT REFERENCES c(cid){act(r)}, z);")
        tables.append("g")
    if r.random() < 0.4:
        out.append(f"CREATE TABLE s(id INTEGER PRIMARY KEY, up INT REFERENCES s(id){act(r)});")
        tables.append("s")
    if r.random() < 0.4:
        out.append("CREATE TABLE log(t);")
        out.append("CREATE TRIGGER cd AFTER DELETE ON c BEGIN INSERT INTO log VALUES ('del '||old.cid); END;")
        out.append("CREATE TRIGGER cu AFTER UPDATE ON c BEGIN INSERT INTO log VALUES "
                   "('upd '||old.cid||' '||ifnull(new.pid,'null')); END;")
        tables.append("log")
    if r.random() < 0.3:
        out.append("CREATE INDEX ci ON c(pid);")

    def val():
        return str(r.choice([1, 2, 3, 4, 5, 6, 7, "NULL", "'3'"]))

    def how():
        return r.choice(["", "OR IGNORE ", "OR REPLACE "])

    state = {"txn": False}
    for i in range(r.randint(15, 40)):
        x = r.random()
        if x < 0.18:
            out.append(f"INSERT {how()}INTO p(id,v) VALUES ({val()}, 'v{i}');")
        elif x < 0.36:
            out.append(f"INSERT {how()}INTO c(cid,pid,w) VALUES ({r.randint(1, 8)}, {val()}, 'w{i}');")
        elif x < 0.42 and "g" in tables:
            out.append(f"INSERT INTO g(cref,z) VALUES ({r.randint(1, 8)}, {i});")
        elif x < 0.48 and "s" in tables:
            out.append(f"INSERT INTO s VALUES ({r.randint(1, 6)}, {r.choice(['NULL', str(r.randint(1, 6))])});")
        elif x < 0.56:
            out.append(f"DELETE FROM p WHERE id = {val()};")
        elif x < 0.6:
            out.append(f"DELETE FROM c WHERE cid = {r.randint(1, 8)};")
        elif x < 0.63 and "s" in tables:
            out.append(f"DELETE FROM s WHERE id = {r.randint(1, 6)};")
        elif x < 0.7:
            out.append(f"UPDATE {how()}p SET id = {val()} WHERE id = {val()};")
        elif x < 0.74:
            out.append(f"UPDATE p SET v = 'u{i}';")
        elif x < 0.8:
            out.append(f"UPDATE c SET pid = {val()} WHERE cid = {r.randint(1, 8)};")
        elif x < 0.83:
            out.append(f"UPDATE c SET cid = cid + 10 WHERE cid = {r.randint(1, 8)};")
        elif x < 0.95:
            other(r, out, state)
        else:
            out.append("DELETE FROM p;")
        if r.random() < 0.3:
            out.append("SELECT 'p', * FROM p ORDER BY 2; SELECT 'c', * FROM c ORDER BY 2;")
    return out, tables


def composite(r):
    out = ["PRAGMA foreign_keys=ON;"]
    coll = r.choice(["", " COLLATE NOCASE"])
    wr = " WITHOUT ROWID" if r.random() < 0.4 else ""
    out.append(f"CREATE TABLE p(a TEXT{coll}, b INT, v, PRIMARY KEY(a,b)){wr};")
    out.append(f"CREATE TABLE p2(id INTEGER PRIMARY KEY, n TEXT UNIQUE{coll});")
    wr = " WITHOUT ROWID" if r.random() < 0.4 else ""
    out.append(f"CREATE TABLE c(id INT PRIMARY KEY, x TEXT DEFAULT 'a', y INT DEFAULT 1, n TEXT, "
               f"FOREIGN KEY(x,y) REFERENCES p(a,b){act(r)}, FOREIGN KEY(n) REFERENCES p2(n){act(r)}){wr};")
    out.append(f"CREATE TABLE d(id INTEGER PRIMARY KEY, cid INT REFERENCES c(id){act(r)});")
    if r.random() < 0.3:
        out.append("CREATE INDEX cxy ON c(x,y);")

    def t():
        return r.choice(["'a'", "'A'", "'b'", "'B'", "NULL"])

    def i():
        return r.choice(["1", "2", "'1'", "NULL"])

    def n():
        return r.choice(["'x'", "'X'", "'y'", "NULL"])

    def how():
        return r.choice(["ABORT", "IGNORE", "REPLACE"])

    state = {"txn": False}
    for k in range(r.randint(20, 45)):
        x = r.random()
        if x < 0.15:
            out.append(f"INSERT OR {how()} INTO p VALUES ({t()}, {i()}, {k});")
        elif x < 0.22:
            out.append(f"INSERT OR {how()} INTO p2(id,n) VALUES ({r.randint(1, 4)}, {n()});")
        elif x < 0.36:
            out.append(f"INSERT OR {how()} INTO c VALUES ({r.randint(1, 6)}, {t()}, {i()}, {n()});")
        elif x < 0.42:
            out.append(f"INSERT INTO d(cid) VALUES ({r.choice(['NULL', str(r.randint(1, 6))])});")
        elif x < 0.5:
            out.append(f"DELETE FROM p WHERE a = {t()};")
        elif x < 0.54:
            out.append(f"DELETE FROM p2 WHERE n = {n()};")
        elif x < 0.58:
            out.append(f"DELETE FROM c WHERE id = {r.randint(1, 6)};")
        elif x < 0.66:
            out.append(f"UPDATE OR {how()} p SET a = {t()} WHERE b = {i()};")
        elif x < 0.7:
            out.append(f"UPDATE p2 SET n = {n()} WHERE id = {r.randint(1, 4)};")
        elif x < 0.75:
            out.append(f"UPDATE c SET x = {t()}, y = {i()} WHERE id = {r.randint(1, 6)};")
        elif x < 0.78:
            out.append(f"UPDATE c SET id = id + 1 WHERE id > {r.randint(0, 6)};")
        elif x < 0.88:
            other(r, out, state)
        elif x < 0.9:
            out.append(r.choice(["DROP TABLE d;", "DROP TABLE p2;", "DROP TABLE p;"]))
        else:
            out.append("SELECT 'p',* FROM p ORDER BY 2,3; SELECT 'c',* FROM c ORDER BY 2; "
                       "SELECT 'd',* FROM d ORDER BY 2;")
    return out, ["p", "p2", "c", "d"]


def main():
    seed = int(sys.argv[1])
    r = random.Random(seed)
    out, tables = (single if seed % 2 == 0 else composite)(r)
    out.append("COMMIT;")
    out.append("PRAGMA foreign_key_check;")
    for t in tables:
        out.append(f"SELECT '{t}', * FROM {t} ORDER BY 2;")
    print("\n".join(out))


if __name__ == "__main__":
    main()
