//! 存储层：redb（纯 Rust 嵌入式 KV，无 C 依赖，单文件）。
//!
//! 表结构与安卓端 legado 的库一一对应，值统一存 JSON —— 书源/订阅源本身就是
//! JSON，字段极多，逐列建表反而容易和安卓端格式漂移。好处是同一份导出文件
//! 可以在 App / Web / 桌面三端直接互导。

use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};

pub type Td = TableDefinition<'static, &'static str, &'static str>;

/// 书源：bookSourceUrl → BookSource JSON
pub const SOURCES: Td = TableDefinition::new("sources");
/// 订阅源：sourceUrl → RssSource JSON
pub const RSS: Td = TableDefinition::new("rss_sources");
/// 书架：bookUrl → Book JSON
pub const SHELF: Td = TableDefinition::new("shelf");
/// 分组：groupName → groupId(JSON)
pub const GROUPS: Td = TableDefinition::new("groups");
/// 书架分组关系：bookUrl → Vec<groupId> JSON
pub const BOOK_GROUPS: Td = TableDefinition::new("book_groups");
/// 净化替换规则：ruleName → ReplaceRule JSON
pub const REPLACE: Td = TableDefinition::new("replace_rules");
/// 目录缓存：tocUrl → Vec<Chapter> JSON
pub const TOC_CACHE: Td = TableDefinition::new("toc");
/// 正文缓存：chapterUrl → 文本（JSON 字符串，保留统一编码路径）
pub const CONTENT_CACHE: Td = TableDefinition::new("content");
/// 阅读进度：bookUrl → Progress JSON
pub const PROGRESS: Td = TableDefinition::new("progress");
/// 杂项：每源响应统计、设置项
pub const KV: Td = TableDefinition::new("kv");

const ALL: &[Td] = &[
    SOURCES,
    RSS,
    SHELF,
    GROUPS,
    BOOK_GROUPS,
    REPLACE,
    TOC_CACHE,
    CONTENT_CACHE,
    PROGRESS,
    KV,
];

pub struct Store {
    db: Database,
    pub path: std::path::PathBuf,
}

fn io_err<E: std::fmt::Display>(e: E) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

impl Store {
    pub fn open(path: impl AsRef<std::path::Path>) -> std::io::Result<Store> {
        let p = path.as_ref().to_path_buf();
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let db = Database::create(&p).map_err(io_err)?;
        let w = db.begin_write().map_err(io_err)?;
        for t in ALL {
            let _ = w.open_table(*t).map_err(io_err)?;
        }
        w.commit().map_err(io_err)?;
        Ok(Store { db, path: p })
    }

    pub fn put_raw(&self, table: Td, key: &str, value: &str) -> std::io::Result<()> {
        let w = self.db.begin_write().map_err(io_err)?;
        {
            let mut t = w.open_table(table).map_err(io_err)?;
            t.insert(key, value).map_err(io_err)?;
        }
        w.commit().map_err(io_err)
    }

    /// 批量写：几十条规则一次提交，比逐条快一个数量级
    pub fn put_many(&self, table: Td, pairs: &[(String, String)]) -> std::io::Result<()> {
        let w = self.db.begin_write().map_err(io_err)?;
        {
            let mut t = w.open_table(table).map_err(io_err)?;
            for (k, v) in pairs {
                t.insert(k.as_str(), v.as_str()).map_err(io_err)?;
            }
        }
        w.commit().map_err(io_err)
    }

    pub fn get_raw(&self, table: Td, key: &str) -> std::io::Result<Option<String>> {
        let r = self.db.begin_read().map_err(io_err)?;
        let t = r.open_table(table).map_err(io_err)?;
        Ok(t.get(key).map_err(io_err)?.map(|v| v.value().to_string()))
    }

    pub fn entries(&self, table: Td) -> std::io::Result<Vec<(String, String)>> {
        let r = self.db.begin_read().map_err(io_err)?;
        let t = r.open_table(table).map_err(io_err)?;
        let mut out = Vec::new();
        for item in t.iter().map_err(io_err)? {
            // redb 3 的 iter 产出 (AccessGuard<K>, AccessGuard<V>) 元组
            let (k, v) = item.map_err(io_err)?;
            out.push((k.value().to_string(), v.value().to_string()));
        }
        Ok(out)
    }

    pub fn remove(&self, table: Td, key: &str) -> std::io::Result<()> {
        let w = self.db.begin_write().map_err(io_err)?;
        {
            let mut t = w.open_table(table).map_err(io_err)?;
            t.remove(key).map_err(io_err)?;
        }
        w.commit().map_err(io_err)
    }

    pub fn put_json<T: serde::Serialize>(
        &self,
        table: Td,
        key: &str,
        value: &T,
    ) -> std::io::Result<()> {
        self.put_raw(table, key, &serde_json::to_string(value).map_err(io_err)?)
    }

    pub fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        table: Td,
        key: &str,
    ) -> std::io::Result<Option<T>> {
        match self.get_raw(table, key)? {
            Some(s) => Ok(Some(serde_json::from_str(&s).map_err(io_err)?)),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 读写与批量与删除() {
        let dir = std::env::temp_dir().join(format!("legado-rs-{}", std::process::id()));
        let store = Store::open(dir.join("test.redb")).expect("建库");
        store.put_raw(SOURCES, "https://a/", "{\"n\":1}").unwrap();
        assert_eq!(store.get_raw(SOURCES, "https://a/").unwrap().unwrap(), "{\"n\":1}");

        let many: Vec<(String, String)> = (0..200)
            .map(|i| (format!("https://s{i}/"), format!("v{i}")))
            .collect();
        store.put_many(SOURCES, &many).unwrap();
        assert_eq!(store.entries(SOURCES).unwrap().len(), 201);

        store.remove(SOURCES, "https://a/").unwrap();
        assert!(store.get_raw(SOURCES, "https://a/").unwrap().is_none());

        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct P {
            idx: usize,
            title: String,
        }
        store
            .put_json(PROGRESS, "b1", &P { idx: 7, title: "第三章".into() })
            .unwrap();
        let back: Option<P> = store.get_json(PROGRESS, "b1").unwrap();
        assert_eq!(back, Some(P { idx: 7, title: "第三章".into() }));

        // 重新打开应还在（持久化验证）
        drop(store);
        let store2 = Store::open(dir.join("test.redb")).unwrap();
        assert_eq!(store2.entries(SOURCES).unwrap().len(), 200);
    }
}
