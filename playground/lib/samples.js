// The playground's sample databases. The HDB one is real open data, built
// ahead of time into demo.db; the others are made up here (every name,
// title and number is invented) and built in the browser by running
// their `setup` SQL on an empty database, so they cost no download.
//
// Generated rows come from a small integer hash, so every visitor (and
// the smoke test) gets exactly the same data.

// A pseudo-random whole number in 0..k-1 picked by the SQL expression x.
// The high bits of a multiplicative hash are the well mixed ones.
const h = (x, k) => `((((${x}) * 2654435761) % 4294967296) / 65536 % ${k})`;

// The idx-th string of a list, as a SQL expression.
const pick = (list, idx) => {
  for (const s of list) if (s.includes("'")) throw new Error(`no quotes in sample words: ${s}`);
  return `json_extract('${JSON.stringify(list)}', '$[' || (${idx}) || ']')`;
};

// n = 1..count, as a recursive CTE prefix.
const upto = (count) =>
  `WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < ${count})`;

const FIRST = ["Aiko", "Ben", "Chloe", "Dev", "Elena", "Farid", "Grace", "Hui Min", "Isaac", "Jun",
  "Kavya", "Liam", "Mei", "Nadia", "Omar", "Priya", "Qi", "Ravi", "Sara", "Tomas", "Uma", "Wei",
  "Xin Yi", "Yusuf", "Zara"];
const LAST = ["Tan", "Lim", "Ng", "Wong", "Kumar", "Rahman", "Lee", "Goh", "Chua", "Pillai",
  "Ong", "Teo", "Ismail", "Koh", "Fernandez", "Yeo", "Menon", "Ho", "Sim", "Aziz"];

// ------------------------------------------------------------------ kopitiam

const KOPITIAM = `
CREATE TABLE outlets(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  area TEXT NOT NULL,
  opened TEXT NOT NULL              -- YYYY-MM-DD
);
CREATE TABLE menu(
  id INTEGER PRIMARY KEY,
  item TEXT NOT NULL UNIQUE,
  category TEXT NOT NULL CHECK (category IN ('Drink', 'Toast', 'Noodles', 'Rice', 'Snack')),
  price REAL NOT NULL CHECK (price > 0),   -- Singapore dollars
  vegetarian INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE orders(
  id INTEGER PRIMARY KEY,
  outlet_id INTEGER NOT NULL REFERENCES outlets(id),
  ordered_at TEXT NOT NULL,         -- 'YYYY-MM-DD HH:MM', local time
  paid_by TEXT NOT NULL CHECK (paid_by IN ('cash', 'card', 'PayNow'))
);
CREATE TABLE order_items(
  order_id INTEGER NOT NULL REFERENCES orders(id),
  menu_id INTEGER NOT NULL REFERENCES menu(id),
  qty INTEGER NOT NULL CHECK (qty > 0),
  PRIMARY KEY (order_id, menu_id)
);
CREATE INDEX orders_outlet_time ON orders(outlet_id, ordered_at);
CREATE INDEX order_items_menu ON order_items(menu_id);

INSERT INTO outlets(name, area, opened) VALUES
  ('Kopi Corner', 'Tiong Bahru', '2019-03-01'),
  ('Morning Brew', 'Jurong East', '2021-07-15'),
  ('Night Owl', 'Bugis', '2023-11-20');

INSERT INTO menu(item, category, price, vegetarian) VALUES
  ('Kopi', 'Drink', 1.60, 1), ('Kopi O', 'Drink', 1.40, 1), ('Kopi C', 'Drink', 1.70, 1),
  ('Teh', 'Drink', 1.60, 1), ('Teh Tarik', 'Drink', 2.00, 1), ('Milo Dinosaur', 'Drink', 3.20, 1),
  ('Iced Lemon Tea', 'Drink', 2.20, 1), ('Barley', 'Drink', 1.80, 1),
  ('Kaya Butter Toast', 'Toast', 2.40, 1), ('French Toast', 'Toast', 3.00, 1),
  ('Peanut Butter Toast', 'Toast', 2.20, 1),
  ('Mee Siam', 'Noodles', 4.50, 0), ('Laksa', 'Noodles', 5.50, 0), ('Mee Goreng', 'Noodles', 5.00, 0),
  ('Vegetarian Bee Hoon', 'Noodles', 3.80, 1),
  ('Nasi Lemak', 'Rice', 4.80, 0), ('Chicken Rice', 'Rice', 5.00, 0),
  ('Curry Puff', 'Snack', 1.80, 0), ('Soft-boiled Eggs', 'Snack', 1.80, 1), ('Ondeh Ondeh', 'Snack', 2.00, 1);

-- 3,000 orders over November 2026: a breakfast and a lunch rush, and
-- Night Owl opens later than the others.
${upto(3000)}
INSERT INTO orders(id, outlet_id, ordered_at, paid_by)
SELECT n, outlet,
       printf('2026-11-%02d %02d:%02d', 1 + ${h("n * 5 + 1", 30)},
              hour + CASE outlet WHEN 3 THEN 5 ELSE 0 END, ${h("n * 7 + 3", 60)}),
       CASE WHEN ${h("n * 11 + 5", 10)} < 4 THEN 'PayNow'
            WHEN ${h("n * 11 + 5", 10)} < 7 THEN 'card' ELSE 'cash' END
FROM (SELECT n, 1 + ${h("n", 3)} AS outlet,
             CASE WHEN ${h("n * 3 + 2", 100)} < 35 THEN 7 + ${h("n * 3 + 2", 100)} % 3
                  WHEN ${h("n * 3 + 2", 100)} < 65 THEN 12 + ${h("n * 3 + 2", 100)} % 2
                  ELSE 10 + ${h("n * 3 + 2", 100)} % 8 END AS hour
      FROM seq);

-- Every order has a drink, and up to two dishes or snacks.
INSERT INTO order_items(order_id, menu_id, qty)
SELECT order_id, menu_id, sum(qty) FROM (
  SELECT o.id AS order_id,
         CASE k WHEN 1 THEN 1 + ${h("o.id * 13 + 7", 8)}
                ELSE 9 + ${h("o.id * 17 + k * 101", 12)} END AS menu_id,
         1 + (${h("o.id * 19 + k", 10)} = 0) AS qty
  FROM orders o, (SELECT 1 AS k UNION ALL SELECT 2 UNION ALL SELECT 3) ks
  WHERE k <= 1 + ${h("o.id * 23 + 9", 3)})
GROUP BY order_id, menu_id;

CREATE VIEW receipts AS
SELECT o.id AS order_id, o.ordered_at, t.name AS outlet, o.paid_by,
       count(*) AS lines, sum(i.qty) AS items, round(sum(i.qty * m.price), 2) AS total
FROM orders o
JOIN outlets t ON t.id = o.outlet_id
JOIN order_items i ON i.order_id = o.id
JOIN menu m ON m.id = i.menu_id
GROUP BY o.id;
`;

const KOPITIAM_EXAMPLES = [
  {
    title: "Best sellers",
    sql: `SELECT m.item, m.category, sum(i.qty) AS sold,
       round(sum(i.qty * m.price), 2) AS revenue
FROM order_items i JOIN menu m ON m.id = i.menu_id
GROUP BY m.id
ORDER BY sold DESC
LIMIT 10;`,
  },
  {
    title: "Revenue per outlet",
    sql: `SELECT outlet, count(*) AS orders, round(sum(total), 2) AS revenue,
       round(avg(total), 2) AS avg_receipt
FROM receipts
GROUP BY outlet
ORDER BY revenue DESC;`,
  },
  {
    title: "Busiest hours",
    sql: `SELECT substr(ordered_at, 12, 2) AS hour, count(*) AS orders,
       printf('%.1f%%', 100.0 * count(*) / (SELECT count(*) FROM orders)) AS share
FROM orders
GROUP BY hour
ORDER BY hour;`,
  },
  {
    title: "How people pay, by outlet",
    sql: `SELECT t.name AS outlet,
       count(*) FILTER (WHERE paid_by = 'PayNow') AS paynow,
       count(*) FILTER (WHERE paid_by = 'card') AS card,
       count(*) FILTER (WHERE paid_by = 'cash') AS cash
FROM orders o JOIN outlets t ON t.id = o.outlet_id
GROUP BY t.id;`,
  },
  {
    title: "Daily revenue with a 7-day average",
    sql: `SELECT day, revenue,
       round(avg(revenue) OVER (ORDER BY day ROWS 6 PRECEDING), 2) AS avg_7_days
FROM (SELECT date(ordered_at) AS day, round(sum(total), 2) AS revenue
      FROM receipts GROUP BY day)
ORDER BY day;`,
  },
  {
    title: "What goes with Kaya Butter Toast?",
    sql: `SELECT m.item, count(*) AS together
FROM order_items a
JOIN order_items b ON b.order_id = a.order_id AND b.menu_id <> a.menu_id
JOIN menu m ON m.id = b.menu_id
WHERE a.menu_id = (SELECT id FROM menu WHERE item = 'Kaya Butter Toast')
GROUP BY m.id
ORDER BY together DESC
LIMIT 5;`,
  },
  {
    title: "Biggest receipt at each outlet",
    sql: `SELECT outlet, order_id, ordered_at, items, total
FROM (SELECT *, rank() OVER (PARTITION BY outlet ORDER BY total DESC) AS r
      FROM receipts)
WHERE r = 1
ORDER BY total DESC;`,
  },
  {
    title: "Writing: raise the price of drinks",
    sql: `-- Changes stay in your browser. "Reset" in the sidebar brings the sample back.
UPDATE menu SET price = round(price * 1.1, 1) WHERE category = 'Drink'
RETURNING item, price;`,
  },
];

// ------------------------------------------------------------------ library

const ADJ = ["Quiet", "Silver", "Hidden", "Last", "Burning", "Paper", "Northern", "Small", "Long",
  "Golden", "Broken", "Lost", "Endless", "Secret", "Midnight"];
const NOUN = ["Harbour", "Garden", "Orchard", "River", "Lantern", "Island", "Library", "Season",
  "Monsoon", "Bridge", "Kingdom", "Tide"];
const PAIRS = ADJ.length * NOUN.length; // 7 is coprime to 180: 90 distinct titles
const GENRES = ["Fiction", "Mystery", "Science fiction", "History", "Poetry", "Children", "Travel"];
const AUTHORS = [
  ["Amara Quill", 1961, "Singapore"], ["Bastian Roe", 1948, "Germany"], ["Celia Marsh", 1975, "United Kingdom"],
  ["Daniel Okoro", 1982, "Nigeria"], ["Eun-ji Park", 1990, "South Korea"], ["Fenna Vos", 1957, "Netherlands"],
  ["Gopal Iyer", 1969, "India"], ["Hana Sato", 1986, "Japan"], ["Ignacio Vela", 1973, "Chile"],
  ["Jia Hui Low", 1994, "Singapore"], ["Kofi Mensah", 1964, "Ghana"], ["Lucia Ferri", 1979, "Italy"],
  ["Marek Nowak", 1952, "Poland"], ["Nur Aisyah", 1988, "Malaysia"], ["Oskar Lind", null, "Sweden"],
];

const LIBRARY = `
CREATE TABLE authors(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  born INTEGER,                     -- year; NULL when unknown
  country TEXT NOT NULL
);
CREATE TABLE books(
  id INTEGER PRIMARY KEY,
  title TEXT NOT NULL,
  author_id INTEGER NOT NULL REFERENCES authors(id),
  genre TEXT NOT NULL,
  published INTEGER NOT NULL,       -- year
  pages INTEGER NOT NULL,
  copies INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE members(
  id INTEGER PRIMARY KEY,
  card_no TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  joined TEXT NOT NULL              -- YYYY-MM-DD
);
CREATE TABLE loans(
  id INTEGER PRIMARY KEY,
  book_id INTEGER NOT NULL REFERENCES books(id),
  member_id INTEGER NOT NULL REFERENCES members(id),
  borrowed TEXT NOT NULL,           -- YYYY-MM-DD
  due TEXT NOT NULL,
  returned TEXT                     -- NULL while the book is out
);
CREATE INDEX books_author ON books(author_id);
CREATE INDEX loans_member ON loans(member_id);
CREATE INDEX loans_book ON loans(book_id);

INSERT INTO authors(name, born, country) VALUES
${AUTHORS.map(([n, b, c]) => `  ('${n}', ${b ?? "NULL"}, '${c}')`).join(",\n")};

-- 90 books with made-up titles.
${upto(90)}
INSERT INTO books(id, title, author_id, genre, published, pages, copies)
SELECT n,
       'The ' || ${pick(ADJ, `n * 7 % ${PAIRS} % ${ADJ.length}`)} || ' ' || ${pick(NOUN, `n * 7 % ${PAIRS} / ${ADJ.length}`)},
       1 + ${h("n * 7 + 3", AUTHORS.length)},
       ${pick(GENRES, h("n * 11 + 4", GENRES.length))},
       1950 + ${h("n * 13 + 5", 76)},
       90 + ${h("n * 17 + 6", 520)},
       2 + ${h("n * 19 + 7", 3)}
FROM seq;

-- 150 members.
${upto(150)}
INSERT INTO members(id, card_no, name, joined)
SELECT n, printf('M%04d', n),
       ${pick(FIRST, h("n * 3 + 11", FIRST.length))} || ' ' || ${pick(LAST, h("n * 7 + 13", LAST.length))},
       date('2018-01-01', '+' || ${h("n * 5 + 17", 3200)} || ' days')
FROM seq;

-- 2,000 loans in 2026, up to 30 November, by the first 130 members (the
-- rest never borrowed). Loans run 21 days; a few are still out, some of
-- those overdue.
${upto(2000)}
INSERT INTO loans(id, book_id, member_id, borrowed, due, returned)
SELECT n, book, member, borrowed, date(borrowed, '+21 days'),
       CASE WHEN borrowed > '2026-11-16' AND ${h("n * 29 + 1", 2)} > 0 THEN NULL
            WHEN ${h("n * 31 + 2", 90)} = 0 THEN NULL
            ELSE min(date(borrowed, '+' || (2 + ${h("n * 37 + 3", 30)}) || ' days'), '2026-11-30') END
FROM (SELECT n,
             1 + min(${h("n * 7 + 5", 90)}, ${h("n * 3 + 1", 90)}) AS book,
             1 + ${h("n * 11 + 9", 130)} AS member,
             date('2026-01-01', '+' || ${h("n * 13 + 7", 334)} || ' days') AS borrowed
      FROM seq);

-- A book is never lent out more times than the library has copies.
UPDATE books SET copies = max(copies,
  (SELECT count(*) FROM loans WHERE book_id = books.id AND returned IS NULL));
`;

const LIBRARY_EXAMPLES = [
  {
    title: "Overdue on 1 December 2026",
    sql: `-- The data runs to 30 November 2026, so "today" is fixed here.
SELECT m.name, b.title, l.due,
       julianday('2026-12-01') - julianday(l.due) AS days_late
FROM loans l
JOIN members m ON m.id = l.member_id
JOIN books b ON b.id = l.book_id
WHERE l.returned IS NULL AND l.due < '2026-12-01'
ORDER BY days_late DESC;`,
  },
  {
    title: "Most borrowed books",
    sql: `SELECT b.title, a.name AS author, count(*) AS loans
FROM loans l
JOIN books b ON b.id = l.book_id
JOIN authors a ON a.id = b.author_id
GROUP BY b.id
ORDER BY loans DESC
LIMIT 10;`,
  },
  {
    title: "Loans per genre per month",
    sql: `SELECT b.genre,
       count(*) FILTER (WHERE l.borrowed < '2026-07-01') AS first_half,
       count(*) FILTER (WHERE l.borrowed >= '2026-07-01') AS second_half
FROM loans l JOIN books b ON b.id = l.book_id
GROUP BY b.genre
ORDER BY b.genre;`,
  },
  {
    title: "Members who never borrowed",
    sql: `SELECT card_no, name, joined
FROM members m
WHERE NOT EXISTS (SELECT 1 FROM loans l WHERE l.member_id = m.id)
ORDER BY joined;`,
  },
  {
    title: "How long people keep books",
    sql: `SELECT b.genre, count(*) AS returned_loans,
       round(avg(julianday(l.returned) - julianday(l.borrowed)), 1) AS avg_days
FROM loans l JOIN books b ON b.id = l.book_id
WHERE l.returned IS NOT NULL
GROUP BY b.genre
ORDER BY avg_days DESC;`,
  },
  {
    title: "Copies on the shelf right now",
    sql: `SELECT b.title, b.copies,
       count(l.id) AS out_now,
       b.copies - count(l.id) AS on_shelf
FROM books b
LEFT JOIN loans l ON l.book_id = b.id AND l.returned IS NULL
GROUP BY b.id
ORDER BY on_shelf, b.title
LIMIT 15;`,
  },
  {
    title: "Authors with unknown birth years (NULL)",
    sql: `SELECT name, country, born, coalesce(born, 'unknown') AS shown
FROM authors
ORDER BY born IS NULL DESC, born;`,
  },
];

// ------------------------------------------------------------------ school

const COURSES = [
  ["MA101", "Calculus", "Mr Lim", 4], ["MA102", "Statistics", "Ms Rao", 3],
  ["CS101", "Programming", "Ms Ong", 4], ["CS102", "Databases", "Mr Ortega", 3],
  ["PH101", "Physics", "Dr Tan", 4], ["CH101", "Chemistry", "Dr Sim", 4],
  ["EN101", "Writing", "Ms Haddad", 2], ["HI101", "World History", "Mr Koh", 2],
  ["AR101", "Art and Design", "Ms Yeo", 2], ["EC101", "Economics", "Mr Bose", 3],
];
const HOUSES = ["Kingfisher", "Hornbill", "Heron", "Sunbird"];

const SCHOOL = `
CREATE TABLE students(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  year INTEGER NOT NULL CHECK (year BETWEEN 1 AND 4),
  house TEXT NOT NULL
);
CREATE TABLE courses(
  id INTEGER PRIMARY KEY,
  code TEXT NOT NULL UNIQUE,
  title TEXT NOT NULL,
  teacher TEXT NOT NULL,
  credits INTEGER NOT NULL
);
CREATE TABLE enrolments(
  student_id INTEGER NOT NULL REFERENCES students(id),
  course_id INTEGER NOT NULL REFERENCES courses(id),
  term TEXT NOT NULL,               -- '2026-T1' or '2026-T2'
  score INTEGER CHECK (score BETWEEN 0 AND 100),   -- NULL until graded
  PRIMARY KEY (student_id, course_id, term)
);
CREATE INDEX enrolments_course ON enrolments(course_id, term);

INSERT INTO courses(code, title, teacher, credits) VALUES
${COURSES.map(([c, t, who, cr]) => `  ('${c}', '${t}', '${who}', ${cr})`).join(",\n")};

-- 160 students.
${upto(160)}
INSERT INTO students(id, name, year, house)
SELECT n,
       ${pick(FIRST, h("n * 7 + 1", FIRST.length))} || ' ' || ${pick(LAST, h("n * 11 + 2", LAST.length))},
       1 + ${h("n * 13 + 3", 4)},
       ${pick(HOUSES, h("n * 17 + 4", HOUSES.length))}
FROM seq;

-- Each student takes four of the ten courses each term; the second term
-- is not fully graded yet.
INSERT INTO enrolments(student_id, course_id, term, score)
SELECT s.id, c.id, t.term,
       CASE WHEN t.term = '2026-T2' AND ${h("s.id * 41 + c.id * 7", 4)} = 0 THEN NULL
            ELSE min(100, 30 + ${h("s.id * 3 + 1", 25)} * 2 + ${h("s.id * 43 + c.id * 13 + length(t.term)", 25)}) END
FROM students s, courses c, (SELECT '2026-T1' AS term UNION ALL SELECT '2026-T2') t
WHERE (c.id + s.id + CASE t.term WHEN '2026-T1' THEN 0 ELSE 5 END) % 10 < 4;
`;

const SCHOOL_EXAMPLES = [
  {
    title: "Average score per course",
    sql: `SELECT c.code, c.title, c.teacher, count(e.score) AS graded,
       round(avg(e.score), 1) AS avg_score
FROM courses c JOIN enrolments e ON e.course_id = c.id
GROUP BY c.id
ORDER BY avg_score DESC;`,
  },
  {
    title: "Letter grades with CASE",
    sql: `SELECT CASE WHEN score >= 80 THEN 'A'
            WHEN score >= 70 THEN 'B'
            WHEN score >= 60 THEN 'C'
            WHEN score >= 50 THEN 'D'
            ELSE 'F' END AS grade,
       count(*) AS students
FROM enrolments
WHERE score IS NOT NULL
GROUP BY grade
ORDER BY grade;`,
  },
  {
    title: "Top three in each course (window functions)",
    sql: `SELECT code, name, score, place
FROM (SELECT c.code, s.name, e.score,
             rank() OVER (PARTITION BY c.id ORDER BY e.score DESC) AS place
      FROM enrolments e
      JOIN students s ON s.id = e.student_id
      JOIN courses c ON c.id = e.course_id
      WHERE e.term = '2026-T1')
WHERE place <= 3
ORDER BY code, place;`,
  },
  {
    title: "Credit-weighted average per student",
    sql: `SELECT s.name, s.year,
       round(sum(e.score * c.credits) * 1.0 / sum(c.credits), 1) AS weighted_avg,
       sum(c.credits) AS graded_credits
FROM students s
JOIN enrolments e ON e.student_id = s.id
JOIN courses c ON c.id = e.course_id
WHERE e.score IS NOT NULL
GROUP BY s.id
HAVING graded_credits >= 20
ORDER BY weighted_avg DESC
LIMIT 15;`,
  },
  {
    title: "House cup: average score by house",
    sql: `SELECT s.house, count(DISTINCT s.id) AS students,
       round(avg(e.score), 2) AS avg_score
FROM students s JOIN enrolments e ON e.student_id = s.id
GROUP BY s.house
ORDER BY avg_score DESC;`,
  },
  {
    title: "Took Programming but not Databases (EXCEPT)",
    sql: `SELECT s.name FROM students s JOIN enrolments e ON e.student_id = s.id
WHERE e.course_id = (SELECT id FROM courses WHERE code = 'CS101')
EXCEPT
SELECT s.name FROM students s JOIN enrolments e ON e.student_id = s.id
WHERE e.course_id = (SELECT id FROM courses WHERE code = 'CS102')
ORDER BY 1;`,
  },
  {
    title: "Still to be graded",
    sql: `SELECT c.code, count(*) AS ungraded
FROM enrolments e JOIN courses c ON c.id = e.course_id
WHERE e.score IS NULL
GROUP BY c.code
ORDER BY ungraded DESC;`,
  },
];

// ------------------------------------------------------------------ HDB (real data)

const HDB_EXAMPLES = [
  {
    title: "Average price by town, 2026",
    sql: `SELECT town, count(*) AS sales, round(avg(price)) AS avg_price
FROM sales
WHERE month >= '2026-01'
GROUP BY town
ORDER BY avg_price DESC;`,
  },
  {
    title: "Ten most expensive flats",
    sql: `SELECT month, town, flat_type, block, street, storey_range, price
FROM sales
ORDER BY price DESC
LIMIT 10;`,
  },
  {
    title: "Index search: one town, one year",
    sql: `-- The plan shows an index search on (town_id, month), not a scan.
SELECT month, flat_type, storey_range, price
FROM resale
WHERE town_id = (SELECT id FROM towns WHERE name = 'PUNGGOL')
  AND month BETWEEN '2026-01' AND '2026-12'
ORDER BY month DESC, price DESC
LIMIT 20;`,
  },
  {
    title: "Price per square metre by region and year",
    sql: `SELECT t.region, substr(r.month, 1, 4) AS year,
       round(avg(r.price / r.floor_area_sqm)) AS price_per_sqm
FROM resale r JOIN towns t ON t.id = r.town_id
WHERE r.flat_type = '4 ROOM'
GROUP BY 1, 2
ORDER BY 1, 2;`,
  },
  {
    title: "Million-dollar flats per year",
    sql: `SELECT substr(month, 1, 4) AS year,
       count(*) FILTER (WHERE price >= 1000000) AS million_plus,
       count(*) AS all_sales,
       printf('%.2f%%', 100.0 * count(*) FILTER (WHERE price >= 1000000) / count(*)) AS share
FROM resale
GROUP BY year
ORDER BY year;`,
  },
  {
    title: "Covering index: price range by flat type",
    sql: `-- Answered from the index alone (COVERING INDEX in the plan).
SELECT flat_type, min(price), max(price), count(*)
FROM resale
WHERE flat_type IN ('3 ROOM', '4 ROOM', '5 ROOM')
GROUP BY flat_type;`,
  },
  {
    title: "Subquery: towns above the national average",
    sql: `SELECT name, region,
       (SELECT round(avg(price)) FROM resale r WHERE r.town_id = t.id) AS avg_price
FROM towns t
WHERE (SELECT avg(price) FROM resale r WHERE r.town_id = t.id)
      > (SELECT avg(price) FROM resale)
ORDER BY avg_price DESC;`,
  },
  {
    title: "Window functions: priciest flat per town, and running totals",
    sql: `SELECT town, month, flat_type, price,
       rank() OVER (PARTITION BY town ORDER BY price DESC) AS rank_in_town,
       sum(price) OVER (PARTITION BY town ORDER BY month
                        ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running_total
FROM sales
WHERE month >= '2026-10'
ORDER BY town, rank_in_town
LIMIT 30;`,
  },
  {
    title: "JSON: each region as a document",
    sql: `SELECT region,
       json_group_array(json_object('town', name, 'sales', n)) AS towns
FROM (SELECT t.region, t.name, count(*) AS n
      FROM resale r JOIN towns t ON t.id = r.town_id
      WHERE r.month >= '2026-01'
      GROUP BY t.region, t.name)
GROUP BY region;`,
  },
  {
    title: "json_each: a JSON list as a table",
    sql: `SELECT j.value AS flat_type,
       count(s.price) AS sales,
       round(avg(s.price)) AS avg_price
FROM json_each('["3 ROOM", "4 ROOM", "5 ROOM", "EXECUTIVE"]') AS j
LEFT JOIN sales s ON s.flat_type = j.value AND s.month >= '2026-01'
GROUP BY j.key
ORDER BY j.key;`,
  },
  {
    title: "Recursive CTE: monthly sales with gaps filled",
    sql: `WITH RECURSIVE months(m) AS (
  SELECT '2025-01'
  UNION ALL
  SELECT strftime('%Y-%m', m || '-01', '+1 month') FROM months WHERE m < '2025-12'
)
SELECT m AS month,
       (SELECT count(*) FROM resale WHERE month = m AND town_id = 1) AS ang_mo_kio
FROM months;`,
  },
  {
    title: "Lease decay: remaining lease vs price",
    sql: `SELECT (2026 - lease_commence_year) / 10 * 10 AS age_band,
       count(*) AS sales,
       round(avg(price)) AS avg_price
FROM resale
WHERE flat_type = '4 ROOM' AND month >= '2026-01'
GROUP BY age_band
ORDER BY age_band;`,
  },
  {
    title: "Writing: a table of your own (then Download)",
    sql: `-- Changes stay in your browser; "Download" saves them as a SQLite file.
CREATE TABLE IF NOT EXISTS shortlist(
  id INTEGER PRIMARY KEY,
  town TEXT NOT NULL,
  budget INT CHECK (budget > 0)
);
INSERT INTO shortlist(town, budget)
SELECT town, round(avg(price)) FROM sales
WHERE month >= '2026-01' AND flat_type = '4 ROOM'
GROUP BY town ORDER BY 2 LIMIT 5;
SELECT * FROM shortlist;`,
  },
  {
    title: "The schema itself",
    sql: `SELECT type, name, tbl_name, sql FROM sqlite_schema;`,
  },
];

const ANY_EXAMPLES = [
  {
    title: "The schema itself",
    sql: `SELECT type, name, tbl_name, sql FROM sqlite_schema;`,
  },
];

const EMPTY_EXAMPLES = [
  {
    title: "Make a table, fill it, query it",
    sql: `CREATE TABLE IF NOT EXISTS todo(
  id INTEGER PRIMARY KEY,
  task TEXT NOT NULL,
  done INTEGER NOT NULL DEFAULT 0
);
INSERT INTO todo(task, done) VALUES ('Try Little SQL', 1), ('Write a query', 0);
SELECT * FROM todo;`,
  },
  {
    title: "No tables needed: dates and maths",
    sql: `SELECT date('now') AS today,
       strftime('%W', 'now') AS week_of_year,
       round(pi() * 2, 4) AS tau,
       printf('%.3f', 2.0 / 3) AS two_thirds;`,
  },
  ...ANY_EXAMPLES,
];

/**
 * Every built-in database. `file` is fetched and opened as is; `setup` is
 * run on an empty database. `real` marks real-world data (with `credit`).
 */
export const SAMPLES = [
  {
    id: "hdb",
    title: "HDB resale prices",
    blurb: "Every HDB resale flat sold in Singapore, January 2022 to November 2026: 127,863 sales. Real open data.",
    file: "demo.db",
    real: true,
    examples: HDB_EXAMPLES,
  },
  {
    id: "kopitiam",
    title: "Kopitiam orders",
    blurb: "A made-up chain of three coffee shops: menu, 3,000 orders in November 2026 and what was on them.",
    setup: KOPITIAM,
    examples: KOPITIAM_EXAMPLES,
  },
  {
    id: "library",
    title: "Library loans",
    blurb: "A made-up lending library: authors, 90 books, 150 members and 2,000 loans in 2026, some still out.",
    setup: LIBRARY,
    examples: LIBRARY_EXAMPLES,
  },
  {
    id: "school",
    title: "School grades",
    blurb: "A made-up school: 160 students, 10 courses and their scores over two terms, some not graded yet.",
    setup: SCHOOL,
    examples: SCHOOL_EXAMPLES,
  },
  {
    id: "empty",
    title: "Empty database",
    blurb: "Nothing in it yet. Create tables and fill them; Download saves the file.",
    setup: "",
    examples: EMPTY_EXAMPLES,
  },
];

export const FILE_EXAMPLES = ANY_EXAMPLES;

export function sampleById(id) {
  return SAMPLES.find((s) => s.id === id) || null;
}
