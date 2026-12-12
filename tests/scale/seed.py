# Seed a Notion-import-sized workspace: 16,431 pages in one space, nested up to 6 deep.
import sqlite3, sys, random, uuid, time
db = sqlite3.connect(sys.argv[1])
uid = db.execute("SELECT id FROM users LIMIT 1").fetchone()[0]
now = int(time.time() * 1000)
sid = uuid.uuid4().hex[:16]
db.execute("INSERT INTO spaces(id,key,name,icon,created_by,created_at) VALUES(?,?,?,?,?,?)", (sid, "NOTION", "Notion import", "📥", uid, now))
db.execute("INSERT INTO space_members(space_id,user_id,role) VALUES(?,?,?)", (sid, uid, "admin"))
random.seed(1)
N = 16431
ids, depth = [], {}
rows = []
for i in range(N):
    pid = uuid.uuid4().hex[:16]
    if i < 60:
        parent = None
    else:
        # attach under a random earlier page that isn't too deep
        while True:
            parent = ids[random.randrange(len(ids))]
            if depth[parent] < 6: break
    depth[pid] = 0 if parent is None else depth[parent] + 1
    ids.append(pid)
    rows.append((pid, sid, parent, f"Imported page {i}", "📄", "page", "published", float(i * 1024), uid, now, uid, now, 1, now))
db.executemany("INSERT INTO pages(id,space_id,parent_id,title,icon,kind,status,pos,created_by,created_at,updated_by,updated_at,version,published_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?)", rows)
db.executemany("INSERT INTO blocks(id,page_id,pos,kind,text,ts) VALUES(?,?,?,?,?,?)", [(uuid.uuid4().hex[:16], r[0], 1024.0, "p", f"Body text of imported page {k} about topic {k % 97}", now) for k, r in enumerate(rows)])
db.executemany("INSERT INTO labels(page_id,label) VALUES(?,?)", [(r[0], "notion") for r in rows[::7]])
db.commit()
print("seeded", N, "pages; max depth", max(depth.values()))
