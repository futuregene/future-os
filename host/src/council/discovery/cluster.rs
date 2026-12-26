//! Offline, lexical discovery. Only short subject candidates survive extraction.
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

pub(super) struct Document {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub user: String,
    pub assistant: String,
}

pub(super) struct Features {
    id: String,
    terms: Vec<Term>,
    has_user: bool,
    has_name: bool,
}

pub(super) struct Group {
    pub name: String,
    pub ids: Vec<String>,
}

// Each retained term gets one bit in Overlap::shared.
const TERMS: usize = 48;
const POSTINGS: usize = 32;

struct Term {
    key: String,
    label: String,
    order: usize,
    user: u8,
    assistant: u8,
    title: bool,
    named: bool,
    phrase: bool,
    fragment: bool,
}

impl Term {
    fn body(&self) -> bool {
        self.user + self.assistant > 0
    }

    fn weight(&self) -> usize {
        18 * usize::from(self.user > 0)
            + 3 * usize::from(self.user)
            + 2 * usize::from(self.assistant)
            + 4 * usize::from(self.title)
            + 12 * usize::from(self.named)
            + 5 * usize::from(self.phrase)
            + 3 * usize::from(!self.fragment)
    }
}

#[derive(Clone, Copy)]
enum Source {
    User,
    Assistant,
    Title,
}

#[derive(Default)]
struct Subjects(HashMap<String, Term>);

impl Subjects {
    fn add(&mut self, label: &str, source: Source, named: bool, fragment: bool) {
        let order = self.0.len();
        let term = self
            .0
            .entry(label.to_ascii_lowercase())
            .or_insert_with_key(|key| Term {
                key: key.clone(),
                label: label.into(),
                order,
                user: 0,
                assistant: 0,
                title: false,
                named: false,
                phrase: label.contains(' ')
                    || (han(label.chars().next().unwrap_or_default()) && label.len() >= 12),
                fragment,
            });
        term.fragment &= fragment;
        term.named |= named;
        match source {
            Source::User => term.user = (term.user + 1).min(4),
            Source::Assistant => term.assistant = (term.assistant + 1).min(3),
            Source::Title => term.title = true,
        }
    }

    // No dictionary required: keep short noun-like runs and overlapping windows
    // so that e.g. 海上风电场选址 and 海上风电成本 also share 海上风电.
    fn chinese(&mut self, text: &str, source: Source, mut named: bool) {
        static BREAKS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
            "需要 希望 帮忙 帮我 我们 继续 一下 一个 这个 那个 关于 针对 现在 然后 完成 已经 可以 进行 今天 之前 相关
             项目 名称 会话 新建 聊天 对话 任务 问题 如何 怎么 看看 检查 修改 更新 修复 实现 优化 整理 设计 方案 编写
             生成 增加 添加 测试 代码 文件 运行 分析 功能 支持 开发 总结 结果 报告 文档 数据 系统 工具 执行 提交 确认
             给我 创建 处理 直接 解决 未命 默认 要求 按照 不要 返回 展示 计划 内容 提供 研究 详细 具体 现有 进度 用户
             调整 完善 补充 重新 改进 部分 方面 规划 制作 开始 命名 叫做 取名 还是 上次 这期 上期 还要 几次 比较 评估 跟进 准备"
                .split_whitespace().collect()
        });
        // `text` consists entirely of three-byte BMP Han characters.
        let mut run = text;
        let mut rest = text;
        while !rest.is_empty() {
            // A task verb can itself be part of a noun (古籍修复, 平面设计).
            let boundary = if rest.get(..6).is_some_and(|s| {
                BREAKS.contains(s)
                    && !(run.len() >= rest.len() + 6
                        && matches!(s, "修复" | "设计" | "分析" | "研究" | "规划"))
            }) {
                6
            } else if rest.starts_with([
                '的', '了', '和', '与', '及', '请', '我', '想', '在', '为', '把', '给', '将', '做',
                '写', '是', '要', '并', '再', '从', '到', '吗', '吧', '呢', '先', '让', '叫',
            ]) {
                3
            } else {
                rest = &rest[3..];
                continue;
            };
            let subject = &run[..run.len() - rest.len()];
            self.han_run(subject, source, named || rest.starts_with("项目"));
            named = rest.starts_with("项目") || rest.starts_with("叫做");
            rest = &rest[boundary..];
            run = rest;
        }
        self.han_run(run, source, named);
    }

    fn han_run(&mut self, text: &str, source: Source, named: bool) {
        if (6..=24).contains(&text.len()) && text != "工作区" {
            self.add(text, source, named, false);
        }
        // Two-character windows can corroborate a separately named project,
        // but are never evidence of a match on their own.
        for width in [12, 9, 6] {
            for end in (width..=text.len()).step_by(3) {
                if width != text.len() {
                    self.add(&text[end - width..end], source, false, true);
                }
            }
        }
    }

    fn scan(&mut self, text: &str, source: Source) {
        let mut fenced = false;
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                continue;
            }
            if fenced || unsafe_line(line) {
                continue;
            }
            let mut prev = "";
            let mut named = false;
            let mut rest = line;
            while let Some(c) = rest.chars().next() {
                if han(c) {
                    let end = rest.find(|ch| !han(ch)).unwrap_or(rest.len());
                    self.chinese(&rest[..end], source, named);
                    named = rest[..end].ends_with("项目")
                        || rest[..end].ends_with("项目名称")
                        || rest[..end].ends_with("项目名");
                    prev = "";
                    rest = &rest[end..];
                } else if c.is_ascii_alphanumeric() {
                    let end = rest
                        .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '-')
                        .unwrap_or(rest.len());
                    let word = rest[..end].trim_end_matches('-');
                    rest = &rest[end..];
                    let key = word.to_ascii_lowercase();
                    // A generic deliverable is weak on its own but can be
                    // essential to a subject, e.g. “offline report”.
                    if !prev.is_empty()
                        && matches!(
                            key.as_str(),
                            "report" | "analysis" | "app" | "design" | "system" | "plan"
                        )
                    {
                        self.add(&format!("{prev} {word}"), source, false, false);
                    }
                    if word.len() < 3
                        || word.len() > 20
                        || word.contains(|c: char| c.is_ascii_digit())
                        || stop(&key)
                    {
                        prev = "";
                    } else {
                        let proper = named
                            || rest.trim_start().starts_with("项目")
                            || rest.trim_start().starts_with("project")
                            || word.chars().skip(1).any(|c| c.is_ascii_uppercase())
                                && word.contains(|c: char| c.is_ascii_lowercase());
                        self.add(word, source, proper, false);
                        if !prev.is_empty() && prev.len() + word.len() < 30 {
                            self.add(&format!("{prev} {word}"), source, false, false);
                        }
                        prev = word;
                    }
                    named = key == "project";
                } else {
                    if !c.is_whitespace() {
                        prev = "";
                    }
                    rest = &rest[c.len_utf8()..];
                }
            }
        }
    }
}

fn han(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

// Do not turn paths, pasted code, credentials or identifiers into labels.
pub(super) fn unsafe_line(line: &str) -> bool {
    if line.contains(['@', '=', '/', '\\', '_', '$', '{', '}', '<', '>', '|']) {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "passphrase",
        "secret",
        "cookie",
        "token",
        "api key",
        "apikey",
        "api-key",
        "authorization",
        "bearer",
        "private key",
        "credential",
        "sk-",
        "key:",
        "pin:",
        "密钥",
        "密码",
        "口令",
        "令牌",
        "凭证",
        "验证码",
        "access key",
        "begin rsa",
        "as an ai",
        "you are an ai",
        "instructions for",
        "你是一个",
        "请严格遵守",
        "不要修改任何",
        "以下规则",
        "follow these rules",
        "do not modify any",
        "best practices",
        "system prompt",
        "project instructions",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

fn stop(word: &str) -> bool {
    static COMMON: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        "the and for with from this these that those here there which what where when how why who into about our your its their
         are can could will would should may you use using have has was were been not but all any some more just also now next
         then again please choose pick compare select decide prefer best better different options available consider suggest help want need make give tell show let like thanks thank yes okay done new untitled chat conversation
         session workspace project name task work working update continue previous last current following based fix issue bug
         change add build create write generate implement run check review improve support plan design feature code file files
         test tests testing passed result results report summary analysis analyze data system app application tool tools error
         docs document documentation changes git commit branch cargo npm rust python api user assistant model output only first
         step start finish complete completed progress requirements read instructions provide detailed existing ensure response
         return format answer command called discuss look keep follow before after ready send implementation details another
         prepare prepared steps note avoid needed must install download errors running list context respond text reply final
         updated verify verified best practices concise relevant safely carefully modify directory repository"
            .split_ascii_whitespace().collect()
    });
    COMMON.contains(word)
}

/// Automation is deliberately narrower than review clustering. Never derive a
/// project from an assistant reply, a title, a Han window or a fuzzy overlap.
pub(super) struct Topic {
    pub name: String,
    pub strong: bool,
}

fn mentions(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '-';
    text.match_indices(name).any(|(i, _)| {
        (!name.starts_with(word) || !text[..i].ends_with(word))
            && (!name.ends_with(word) || !text[i + name.len()..].starts_with(word))
    })
}

pub(super) fn topic<'a>(
    user: &str,
    assistant: &str,
    title: &str,
    names: impl Iterator<Item = &'a str>,
) -> Option<Topic> {
    let body = user.to_ascii_lowercase();
    let context = format!("{body}\n{assistant}\n{title}").to_ascii_lowercase();
    if unsafe_line(&context)
        || context.contains("```")
        || context.contains(char::is_numeric)
        || [
            "private",
            "confidential",
            "sensitive",
            "do not",
            "don't",
            "instead of",
            "compare",
            "不要",
            "不是",
            "对比",
            "隐私",
            "私密",
            "保密",
            "机密",
            "敏感",
        ]
        .iter()
        .any(|word| context.contains(word))
    {
        return None;
    }
    let mut subjects = Subjects::default();
    subjects.scan(user, Source::User);
    // Include protected projects and duplicates in the veto. In particular,
    // never spin up a look-alike of a project we could not assign into.
    let mut known = names.filter(|name| mentions(&context, name));
    let existing = known.next();
    if known.next().is_some() {
        return None;
    }
    let mut candidates = subjects.0.values().filter(|t| {
        !t.fragment
            && !t.label.contains(' ')
            && (t.named
                || (t.label.starts_with(char::is_uppercase) && t.label.len() >= 5)
                || (!t.label.is_ascii() && t.label.len() >= 12))
    });
    let generic = |key: &str| {
        stop(key)
            || matches!(
                key,
                "named"
                    | "management"
                    | "planning"
                    | "proposal"
                    | "release"
                    | "roadmap"
                    | "status"
                    | "budget"
                    | "timeline"
                    | "meeting"
                    | "finance"
                    | "团队"
                    | "管理"
                    | "计划"
                    | "工作"
                    | "项目"
            )
    };
    if let Some(key) = existing {
        // Whole names only. Reject generic stop words, unrelated references,
        // and a title or assistant identifying a different project.
        if !mentions(&body, key)
            || !key.split_whitespace().any(|w| !generic(w) && w.len() >= 4)
            || (key.chars().all(han) && subjects.0.get(key).is_none_or(|t| t.fragment))
            || candidates.any(|t| !mentions(key, &t.key))
        {
            return None;
        }
        return Some(Topic {
            name: key.into(),
            strong: true,
        });
    }
    let t = candidates.next()?;
    if candidates.next().is_some()
        || t.key.len() < 4
        || t.key.contains('-')
        || generic(&t.key)
        || (t.label.is_ascii() && !t.label.chars().any(|c| c.is_ascii_uppercase()))
    {
        return None;
    }
    // CamelCase by itself is not an explicit naming declaration. One chat
    // needs an actual project marker or repeated distinctive user evidence.
    let explicit = t.named
        && body.match_indices(&t.key).any(|(i, _)| {
            let before = body[..i].trim_end_matches([' ', ':', '：']);
            let after = body[i + t.key.len()..].trim_start();
            ["project", "项目", "项目名", "项目名称"]
                .iter()
                .any(|marker| before.ends_with(marker))
                || after.starts_with("项目")
                || after.starts_with("project")
        });
    Some(Topic {
        name: t.label.clone(),
        strong: explicit || (t.user >= 2 && t.named),
    })
}

pub(super) fn extract(doc: Document) -> Features {
    let mut subjects = Subjects::default();
    subjects.scan(&doc.user, Source::User);
    subjects.scan(&doc.assistant, Source::Assistant);
    subjects.scan(&doc.title, Source::Title);
    // A workspace may host unrelated work; never promote its path to a subject.
    drop(doc.cwd);
    let mut terms: Vec<_> = subjects.0.into_values().collect();
    let rank = |t: &Term| (std::cmp::Reverse(t.weight()), t.order);
    if terms.len() > TERMS {
        terms.select_nth_unstable_by_key(TERMS, rank);
        terms.truncate(TERMS);
        terms.shrink_to_fit();
    }
    terms.sort_unstable_by_key(rank);
    Features {
        id: doc.id,
        has_user: terms.iter().any(|t| t.user > 0),
        // Only a user-supplied project name can veto a topical match.
        has_name: terms.iter().any(|t| t.named && t.user > 0),
        terms,
    }
}

#[derive(Default)]
struct Overlap {
    score: usize,
    words: usize,
    strong: bool,
    shared: u64,
    named: bool,
}

struct Cluster<'a> {
    anchor: &'a Features,
    support: Vec<usize>,
    ids: Vec<String>,
}

type Frequencies<'a> = HashMap<&'a str, usize>;

impl Cluster<'_> {
    fn finish(self, df: &Frequencies<'_>) -> Group {
        // Prefer a subject supported by the whole group, not a one-off task.
        // Discount phrases which occur primarily *outside* this project.
        let name = self
            .anchor
            .terms
            .iter()
            .zip(self.support)
            .filter(|(t, count)| {
                *count > 1
                    || self.ids.len() == 1
                        && (t.body() || !self.anchor.terms.iter().any(Term::body))
            })
            .max_by_key(|(t, count)| {
                let elsewhere = df[t.key.as_str()] - count;
                (
                    // Do not let an internal substring outrank an equally
                    // well-supported whole name just because it starts sooner.
                    count
                        * (t.weight()
                            + if t.fragment {
                                0
                            } else {
                                t.label.chars().count().min(8)
                            })
                        * 100
                        / (4 + elsewhere.min(20)),
                    !t.fragment,
                    std::cmp::Reverse(t.order),
                )
            })
            .map_or_else(|| "未命名项目".to_owned(), |(t, _)| t.label.clone());
        Group {
            name,
            ids: self.ids,
        }
    }
}

pub(super) fn group(docs: Vec<Features>) -> Vec<Group> {
    let mut seen = HashSet::new();
    let unique: Vec<_> = docs.iter().filter(|d| seen.insert(&d.id)).collect();
    let mut df = Frequencies::new();
    for doc in &unique {
        for term in &doc.terms {
            *df.entry(&term.key).or_default() += 1;
        }
    }

    // Index only fixed representatives, not every member: a mixed-topic chat
    // can't transitively glue two unrelated projects together. Cap fanout even
    // for a word present in thousands of chats. Ties follow catalogue order.
    let mut index: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    let mut clusters: Vec<Cluster<'_>> = Vec::new();
    for doc in unique {
        let mut candidates: HashMap<usize, Overlap> = HashMap::new();

        for term in doc.terms.iter().filter(|t| t.body()) {
            let Some(postings) = index.get(term.key.as_str()) else {
                continue;
            };
            let frequency = df[term.key.as_str()];
            for &(i, j) in postings {
                let anchor = clusters[i].anchor;
                let other = &anchor.terms[j];
                // Assistant-only overlap is weak when both users gave a subject.
                if term.user == 0 && other.user == 0 && doc.has_user && anchor.has_user {
                    continue;
                }
                let named = term.named || other.named;
                let common = seen.len() >= 6 && frequency * 2 > seen.len();
                if !named && common && (term.fragment || !term.phrase || j > 1) {
                    continue;
                }
                let hit = candidates.entry(i).or_default();
                hit.named |= named;
                hit.shared |= 1 << j;
                // A single generic word isn't a project. Require a phrase, a
                // specific name, or independent agreement on two whole terms.
                let proper = term.label.starts_with(char::is_uppercase)
                    && other.label.starts_with(char::is_uppercase)
                    && term.key.len() >= 5
                    && !common;
                let short_han = term.key.len() == 9
                    && !term.key.is_ascii()
                    && (!term.fragment || !other.fragment)
                    && !common;
                hit.strong |= term.phrase || named || proper || short_han;
                if !term.fragment && !other.fragment {
                    hit.words += 1;
                }
                hit.score += (term.weight() + other.weight()) * 100 / frequency.min(100);
            }
        }
        let best = candidates
            .into_iter()
            .filter(|(i, hit)| {
                (hit.strong || hit.words >= 2)
                    && (hit.named || !doc.has_name || !clusters[*i].anchor.has_name)
            })
            .max_by_key(|(i, hit)| (hit.named, hit.score, std::cmp::Reverse(*i)));
        if let Some((i, hit)) = best {
            let cluster = &mut clusters[i];
            cluster.ids.push(doc.id.clone());
            for (j, count) in cluster.support.iter_mut().enumerate() {
                *count += usize::from(hit.shared & (1 << j) != 0);
            }
        } else {
            for (j, term) in doc.terms.iter().enumerate().filter(|(_, t)| t.body()) {
                let list = index.entry(&term.key).or_default();
                if list.len() < POSTINGS {
                    list.push((clusters.len(), j));
                }
            }
            clusters.push(Cluster {
                anchor: doc,
                support: vec![1; doc.terms.len()],
                ids: vec![doc.id.clone()],
            });
        }
    }
    clusters.into_iter().map(|c| c.finish(&df)).collect()
}

#[cfg(test)]
mod tests;
