//! Offline, lexical discovery. Only short subject candidates survive extraction.
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

#[derive(Clone)]
pub(super) struct Document {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub user: String,
}

pub(super) struct Features {
    id: String,
    terms: Vec<Term>,
    has_name: bool,
}

pub(super) struct Group {
    pub name: String,
    pub ids: Vec<String>,
}

// Each retained term gets one bit in Overlap::shared.
const TERMS: usize = 48;
const POSTINGS: usize = 32;

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Term {
    key: String,
    label: String,
    order: usize,
    user: u8,
    workspace: bool,
    title: bool,
    named: bool,
    phrase: bool,
    fragment: bool,
    prefix: bool,
}

impl Term {
    fn body(&self) -> bool {
        self.user > 0 || self.workspace
    }

    fn weight(&self) -> usize {
        18 * usize::from(self.user > 0)
            + 3 * usize::from(self.user)
            + 60 * usize::from(self.workspace)
            + 4 * usize::from(self.title)
            + 12 * usize::from(self.named)
            + 5 * usize::from(self.phrase)
            + 3 * usize::from(!self.fragment)
    }
}

#[derive(Clone, Copy)]
enum Source {
    User,
    ReviewUser,
    Workspace,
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
                workspace: false,
                title: false,
                named: false,
                phrase: label.contains(' ')
                    || (han(label.chars().next().unwrap_or_default()) && label.len() >= 12),
                fragment,
                prefix: false,
            });
        term.fragment &= fragment;
        term.named |= named;
        match source {
            Source::User | Source::ReviewUser => term.user = (term.user + 1).min(4),
            Source::Workspace => term.workspace = true,
            Source::Title => term.title = true,
        }
    }

    // No dictionary required: keep short noun-like runs and overlapping windows
    // so that e.g. 海上风电场选址 and 海上风电成本 also share 海上风电.
    fn chinese(&mut self, text: &str, source: Source, mut named: bool, before_project: bool) {
        static BREAKS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
            "需要 希望 帮忙 帮我 我们 继续 一下 一个 这个 那个 关于 针对 现在 然后 完成 已经 可以 进行 今天 之前 相关
             项目 名称 会话 新建 聊天 对话 任务 问题 如何 怎么 看看 检查 修改 更新 修复 实现 优化 整理 设计 方案 编写
             生成 增加 添加 测试 代码 文件 运行 分析 功能 支持 开发 总结 结果 报告 文档 数据 系统 工具 执行 提交 确认
             给我 创建 处理 直接 解决 未命 默认 要求 按照 不要 返回 展示 计划 内容 提供 研究 详细 具体 现有 进度 用户
             调整 完善 补充 重新 改进 部分 方面 规划 制作 开始 命名 叫做 取名 还是 上次 这期 上期 还要 几次 比较 评估 跟进 准备"
                .split_whitespace().collect()
        });
        // Don't split a format instruction such as 只回复一个数字 into a
        // spurious subject (数字). Other runs in the same message still count.
        if chat_prompt(text) {
            return;
        }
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
        self.han_run(run, source, named || before_project);
    }

    fn han_run(&mut self, text: &str, source: Source, named: bool) {
        // Drop the cue before generating windows: otherwise a shorter prefix
        // can still join unrelated sessions, even when the full label is vetoed.
        if chat_prompt(text) {
            return;
        }
        if (6..=24).contains(&text.len()) && text != "工作区" {
            self.add(text, source, named, false);
        }
        // Two-character windows can corroborate a separately named project,
        // but are never evidence of a match on their own.
        for width in [12, 9, 6] {
            for end in (width..=text.len()).step_by(3) {
                if width != text.len() {
                    let part = &text[end - width..end];
                    self.add(part, source, false, true);
                    if end == width && matches!(source, Source::ReviewUser) && review_label(text) {
                        self.0.get_mut(part).unwrap().prefix = true;
                    }
                }
            }
        }
    }

    fn scan_terms(&mut self, text: &str, source: Source, infer_from_case: bool) {
        for line in prose(text) {
            let mut prev = "";
            let mut named = false;
            let mut rest = line;
            while let Some(c) = rest.chars().next() {
                if han(c) {
                    let end = rest.find(|ch| !han(ch)).unwrap_or(rest.len());
                    // In a review, “星河 项目” and “星河项目” identify the same
                    // final noun. Don't broaden unattended filing evidence.
                    let before_project = matches!(source, Source::ReviewUser)
                        && rest[end..].trim_start().starts_with("项目");
                    self.chinese(&rest[..end], source, named, before_project);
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
                            || infer_from_case
                                && word.chars().skip(1).any(|c| c.is_ascii_uppercase())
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

fn prose(text: &str) -> impl Iterator<Item = &str> {
    let mut fenced = false;
    text.lines()
        .filter(move |line| {
            if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
                fenced = !fenced;
                return false;
            }
            !fenced
        })
        .flat_map(|line| line.split('`').step_by(2))
        .filter(|span| !unsafe_line(span))
}

// Do not turn paths, pasted code, credentials or identifiers into labels.
pub(super) fn unsafe_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    line.contains(['@', '=', '/', '\\', '_', '$', '{', '}', '<', '>', '|'])
        || sensitive(&lower)
        || boilerplate(&lower)
}

fn sensitive(lower: &str) -> bool {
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
        "api_key",
        "private_key",
        "access_key",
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
    ]
    .iter()
    .any(|s| lower.contains(s))
}

fn boilerplate(lower: &str) -> bool {
    [
        "as an ai",
        "you are an ai",
        "instructions for",
        "你是一个",
        "会话总管转达 ·",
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

pub(super) fn product_key(name: &str) -> String {
    name.replace([' ', '-', '_'], "").to_ascii_lowercase()
}

// Match the entire bucket name, not a substring of a product like OtherApp.
// A generic suffix or separator does not turn a deferral into a project.
pub(in crate::council) fn catch_all(label: &str) -> bool {
    static BUCKETS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
        "其他 其它 其余 杂项 杂事 零散 未分类 未归类 未分组 未分配 待分类 待归类 暂缓 未命名项目
         other others misc miscellaneous uncategorized uncategorised unclassified ungrouped unassigned catchall"
            .split_ascii_whitespace().collect()
    });
    const SUFFIXES: &str = "类 分类 项目 工作 工作区 事项 事务 任务 会话 对话 主题 内容 杂项 问题
        project projects work items tasks chats sessions conversations topics misc stuff";
    let mut key = label.to_ascii_lowercase();
    key.retain(char::is_alphanumeric);
    BUCKETS.contains(key.as_str())
        || SUFFIXES.split_ascii_whitespace().any(|suffix| {
            key.strip_suffix(suffix)
                .is_some_and(|stem| BUCKETS.contains(stem))
        })
}

// A path is evidence only via its short, human-readable product name. Never
// walk up arbitrary parents (which often contain the account owner's name).
pub(super) fn workspace(cwd: &str) -> Option<String> {
    if cwd.contains("://") || cwd.contains(char::is_control) {
        return None;
    }
    let mut parts = cwd
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != ".")
        .take_while(|p| !p.eq_ignore_ascii_case(".worktrees"));
    let mut name = parts.next()?;
    let mut parent = "";
    for part in parts {
        if name.eq_ignore_ascii_case("chat") || name == ".." {
            return None;
        }
        parent = name;
        name = part;
    }
    let key = product_key(name);
    let generic = "tmp temp var private desktop documents downloads home users root shared public common scratch sandbox
        projects repos repo workspaces default personal general main dev src local code example demo test unnamed untitled
        myproject newproject newfolder chats sessions archive folder worktree apps tasks notes inbox drafts
        工作区 工作目录 桌面 临时 未命名 聊天 默认 通用 公共 共享 文档 下载 项目 文件夹 新建文件夹";
    if matches!(parent.to_ascii_lowercase().as_str(), "home" | "users")
        || !(4..=64).contains(&key.len())
        || name.chars().count() > 32
        || !name.starts_with(|c: char| c.is_ascii_alphabetic() || han(c))
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || han(c) || matches!(c, ' ' | '-' | '_'))
        || unsafe_line(&name.replace('_', "-"))
        || sensitive(&key)
        || key.contains("private")
        || ["chat-", "tmp-", "temp-", "session-", "workspace-"]
            .iter()
            .any(|s| name.to_ascii_lowercase().starts_with(s))
        || stop(&key)
        || catch_all(&key)
        || generic.split_whitespace().any(|s| s == key)
        || key.bytes().filter(u8::is_ascii_digit).count() > 2
        || (key.len() >= 8 && key.bytes().all(|c| c.is_ascii_hexdigit()))
        || (key.is_ascii()
            && (key.len() > 24
                || name.bytes().filter(u8::is_ascii_uppercase).count() > 5
                || (key.len() >= 7 && !key.contains(['a', 'e', 'i', 'o', 'u', 'y']))))
    {
        return None;
    }
    Some(name.replace('_', " "))
}

/// Automation is deliberately narrower than review clustering. Never derive a
/// project from an assistant reply, a title alone, a Han window or a fuzzy overlap.
pub(super) struct Topic {
    pub name: String,
    pub strong: bool,
}

pub(super) fn mentions(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '-';
    text.match_indices(name).any(|(i, _)| {
        (!name.starts_with(word) || !text[..i].ends_with(word))
            && (!name.ends_with(word) || !text[i + name.len()..].starts_with(word))
    })
}

pub(super) fn topic<'a>(
    user: &str,
    title: &str,
    names: impl Iterator<Item = &'a str>,
) -> Option<Topic> {
    infer_topic(user, title, None, names, true).filter(|topic| !catch_all(&topic.name))
}

pub(super) fn local_topic(doc: &Document, names: &[String]) -> Option<Topic> {
    let keys = names
        .iter()
        .map(|n| n.trim().to_ascii_lowercase())
        .collect::<Vec<_>>();
    let names = keys.iter().map(String::as_str);
    match workspace(&doc.cwd) {
        Some(label) => infer_topic(&doc.user, &doc.title, Some(label), names, true),
        None => topic(&doc.user, &doc.title, names),
    }
}

// A deferred conversation needs positive user evidence for its own workspace.
// Unlike local_topic, never fall back to a different subject or a title alone.
pub(super) fn review_workspace(label: &str, user: &str, title: &str) -> Option<String> {
    let name = workspace(label)?;
    if name != label || !review_label(&name) {
        return None;
    }
    // As in extract(), explicit product declarations override the workspace,
    // but mixed-case code identifiers alone do not split a review group.
    infer_topic(user, title, Some(name), std::iter::empty(), false).map(|topic| topic.name)
}

// Compare whole tasks, not individual words or overlapping Han windows. A
// multi-topic opening cannot supply evidence for a parallel work stream.
pub(super) fn single_task(user: &str) -> Option<String> {
    let mut subjects = Subjects::default();
    subjects.scan_terms(user, Source::User, false);
    let mut phrases = subjects
        .0
        .into_values()
        .filter(|t| t.phrase && !t.fragment && !t.named && review_label(&t.label));
    let task = phrases.next()?;
    phrases.next().is_none().then_some(task.key)
}

// Only a whole user subject backed by a title or an explicit declaration
// can rescue a fragment. Do not infer product names here from casing alone.
pub(super) fn supports_subject(doc: &Document, label: &str, titled: bool) -> bool {
    doc.cwd.is_empty()
        && user_subject(doc, label).is_some_and(|s| matches!(s, Subject::Declared) || titled)
}

pub(super) enum Subject {
    Declared,
    Phrase,
}

pub(super) fn user_subject(doc: &Document, label: &str) -> Option<Subject> {
    if veto(&doc.user, &doc.title) {
        return None;
    }
    let mut terms = Subjects::default();
    terms.scan_terms(&doc.user, Source::ReviewUser, false);
    let key = label.to_ascii_lowercase();
    let term = terms.0.get(&key)?;
    if term.fragment || terms.0.values().any(|t| t.named && t.key != key) {
        return None;
    }
    if term.named {
        Some(Subject::Declared)
    } else {
        term.phrase.then_some(Subject::Phrase)
    }
}

fn veto(user: &str, title: &str) -> bool {
    let context = format!("{user}\n{title}").to_ascii_lowercase();
    sensitive(&context)
        || [
            "private",
            "confidential",
            "sensitive",
            "do not",
            "don't",
            "instead of",
            "not about",
            "not project",
            "rather than",
            "不属于",
            "无关",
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
}

fn infer_topic<'a>(
    user: &str,
    title: &str,
    workspace: Option<String>,
    names: impl Iterator<Item = &'a str>,
    infer_from_case: bool,
) -> Option<Topic> {
    if veto(user, title) {
        return None;
    }
    let body = prose(user)
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    let context =
        format!("{body}\n{}", prose(title).collect::<Vec<_>>().join("\n")).to_ascii_lowercase();
    // Long numbers in prose can be account or contact details, not version numbers.
    if context
        .split(|c: char| !c.is_numeric())
        .any(|n| n.len() >= 5)
    {
        return None;
    }
    let mut subjects = Subjects::default();
    subjects.scan_terms(user, Source::User, infer_from_case);
    if subjects.0.is_empty() {
        return None;
    }
    let workspace_key = workspace.as_deref().map(product_key);
    // Include protected projects and duplicates in the veto. In particular,
    // never spin up a look-alike of a project we could not assign into.
    let mut known = names.filter(|name| {
        !name.is_empty()
            && (mentions(&context, name)
                || workspace_key
                    .as_ref()
                    .is_some_and(|k| *k == product_key(name)))
    });
    let existing = known.next();
    if known.next().is_some() {
        return None;
    }
    // A long Han task such as 远程桌面 is a fallback subject, not a competing
    // product when the user has already named one. Keep all explicit vetoes.
    let has_name = subjects.0.values().any(|t| t.named);
    let mut candidates = subjects.0.values().filter(|t| {
        !t.fragment
            && !t.label.contains(' ')
            && (t.named
                || (t.label.starts_with(char::is_uppercase) && t.label.len() >= 5)
                || (!has_name && !t.label.is_ascii() && t.label.len() >= 12))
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
    if let (Some(name), Some(key)) = (workspace, workspace_key) {
        let mut heading = Subjects::default();
        heading.scan_terms(title, Source::Title, infer_from_case);
        // A free-form task or Chinese module name need not repeat the product.
        // But don't use the directory to break ties between named products.
        if existing.is_some_and(|n| product_key(n) != key)
            || subjects
                .0
                .values()
                .chain(heading.0.values())
                .any(|t| t.named && product_key(&t.key) != key)
        {
            return None;
        }
        return Some(Topic {
            name: existing.map_or(name, str::to_owned),
            strong: true,
        });
    }
    if let Some(key) = existing {
        // Whole names only. Reject generic stop words and unrelated references.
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
        strong: explicit
            || (t.named && (t.user >= 2 || mentions(&title.to_ascii_lowercase(), &t.key))),
    })
}

pub(super) fn extract(doc: Document) -> Features {
    let mut subjects = Subjects::default();
    // Mixed case is useful in an unlabelled chat, but fields and types such
    // as projectId are not competing products in a named workspace. Explicit
    // project declarations still override a workspace, and ordinary terms match.
    let workspace = workspace(&doc.cwd);
    let infer_from_case = workspace.is_none();
    subjects.scan_terms(&doc.user, Source::ReviewUser, infer_from_case);
    if !subjects.0.is_empty() {
        if let Some(name) = workspace {
            let key = product_key(&name);
            if !subjects
                .0
                .values()
                .any(|t| t.named && product_key(&t.key) != key)
            {
                subjects.add(&key, Source::Workspace, true, false);
                let term = subjects.0.get_mut(&key).unwrap();
                if term.user == 0 {
                    term.label = name;
                }
            }
        }
    }
    subjects.scan_terms(&doc.title, Source::Title, infer_from_case);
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
        has_name: terms.iter().any(|t| t.named && t.body()),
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
                        && !t.fragment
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

// Conversation controls describe the interaction, not a shared goal. Match
// status checks as whole subjects so 航天进展年鉴 remains a valid name.
pub(super) fn chat_prompt(label: &str) -> bool {
    let label = label.trim_matches(|c: char| !c.is_alphanumeric());
    let label = label.strip_prefix('请').unwrap_or(label);
    let subject = label.strip_prefix("项目").unwrap_or(label);
    matches!(subject, "进展" | "进度" | "进展如何" | "进度如何")
        || matches!(label, "总管转达" | "会话总管转达")
        || [
            "你有什么",
            "你有哪些",
            "你会什么",
            "你能做什么",
            "只回复",
            "只回答",
            "仅回复",
            "仅回答",
        ]
        .iter()
        .any(|prefix| label.starts_with(prefix))
}

// A frequent string need not be a subject. In particular, requests often
// share a determiner, classifier, modal verb or unfinished comparison. Don't
// offer those as project names, even in a repeated template.
pub(super) fn review_label(label: &str) -> bool {
    let label = label.trim();
    if label.is_empty() || unsafe_line(label) || catch_all(label) || chat_prompt(label) {
        return false;
    }
    if !label.chars().all(han) {
        return true;
    }
    label.len() >= 6
        && !label.starts_with([
            '这', '那', '各', '每', '哪', '某', '该', '很', '也', '都', '还', '请',
        ])
        && !label.ends_with([
            '最', '更', '很', '太', '都', '也', '还', '个', '些', '种', '次', '着', '过', '得',
            '但', '如', '就', '不',
        ])
        && !label.trim_start_matches('个').contains(['个', '些'])
        && ![
            "可能",
            "应该",
            "是否",
            "如果",
            "怎么",
            "需要",
            "可以",
            "一下",
            "然后",
            "这样",
            "最常",
            "最好",
            "能不能",
            "能否",
            "那样",
            "目前",
            "现在",
        ]
        .iter()
        .any(|part| label.contains(part))
}

// A task repeated under different, independently named products cannot
// identify either of them. A comparison mentioning both must not become a
// representative that joins them together, whichever ID it happens to have.
fn disambiguate(docs: &mut Vec<Features>) {
    let mut products = HashSet::new();
    let mut owners = HashMap::new();
    let mut shared = HashSet::new();
    for doc in docs.iter().filter(|d| d.has_name) {
        let mut names = doc.terms.iter().filter(|t| t.named);
        let (Some(product), None) = (names.next(), names.next()) else {
            continue;
        };
        products.insert(product.key.clone());
        for term in doc.terms.iter().filter(|t| !t.named) {
            if owners
                .insert(&term.key, &product.key)
                .is_some_and(|p| p != &product.key)
            {
                shared.insert(term.key.clone());
            }
        }
    }
    docs.retain_mut(|doc| {
        if !doc.has_name {
            return true;
        }
        doc.terms.retain(|t| t.named || !shared.contains(&t.key));
        doc.terms
            .iter()
            .filter(|t| t.named && products.contains(&t.key))
            .nth(1)
            .is_none()
    });
}

// Build representatives from the entire inventory first. Prefer an explicit
// product or a supported workspace over a generic task that happened to be
// recent. Interior n-grams can neither name nor unite projects. A common
// prefix still lets 海上风电场选址 and 海上风电成本 share 海上风电.
pub(super) fn overview(mut docs: Vec<Features>, known: &HashSet<String>) -> Vec<Group> {
    for doc in &mut docs {
        doc.terms
            .retain(|t| t.body() && (!t.fragment || t.prefix) && review_label(&t.label));
        doc.has_name = doc.terms.iter().any(|t| t.named);
        // Use the same identity as workspace and existing-project matching,
        // without collapsing ordinary hyphenated task words or counting an
        // alias twice in one document. Terms are already in evidence order.
        if doc.terms.iter().any(|t| t.named && t.key.contains('-')) {
            let mut seen = HashSet::new();
            doc.terms.retain_mut(|t| {
                if t.named {
                    t.key = product_key(&t.key);
                }
                seen.insert(t.key.clone())
            });
        }
    }
    disambiguate(&mut docs);
    // Prefer a focused representative over a long, multi-topic opening.
    // Break ties by the evidence itself rather than an arbitrary session ID.
    let rank = |d: &Features| {
        (
            !d.has_name,
            !d.terms.iter().any(|t| t.workspace),
            d.terms.len(),
        )
    };
    docs.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.terms.cmp(&b.terms)));
    // A lone task can still identify a real product for the rest of the
    // history, but only with a whole named or title-backed user subject.
    // Capitalization is not a reliable substitute, especially across scripts.
    let supported: HashSet<_> = docs
        .iter()
        .filter(|doc| doc.has_name || doc.terms.iter().any(|t| t.title && !t.fragment))
        .map(|doc| doc.id.clone())
        .collect();
    let mut groups = group(docs);
    // Representative order is internal. Return members and groups in the
    // stable inventory order used by discovery and its review pages.
    for group in &mut groups {
        group.ids.sort_unstable();
    }
    groups.sort_unstable_by(|a, b| a.ids[0].cmp(&b.ids[0]));
    groups.retain(|g| {
        review_label(&g.name)
            && (g.ids.len() > 1
                || supported.contains(&g.ids[0])
                || known.contains(&product_key(&g.name)))
    });
    groups
}

pub(super) fn group(docs: Vec<Features>) -> Vec<Group> {
    let mut seen = HashSet::new();
    let unique: Vec<_> = docs.iter().filter(|d| seen.insert(&d.id)).collect();
    let mut df = Frequencies::new();
    let mut corroborated = HashSet::new();
    for doc in &unique {
        for term in &doc.terms {
            *df.entry(&term.key).or_default() += 1;
            if term.body() && term.title && !term.fragment {
                corroborated.insert(term.key.as_str());
            }
        }
    }
    // A phrase in every opening is uninformative if most conversations
    // already have more specific, recurring subjects. Keep single-subject
    // histories intact and never demote named or title-backed products.
    let specific = |t: &Term| {
        let frequency = df[t.key.as_str()];
        t.body()
            && t.phrase
            && !t.fragment
            && frequency >= super::INITIAL_MINIMUM
            && frequency * 2 <= seen.len()
    };
    let multiple_subjects = seen.len() >= 6
        && unique
            .iter()
            .filter(|doc| doc.terms.iter().any(specific))
            .nth(seen.len() / 2)
            .is_some();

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
            let common = seen.len() >= 6 && frequency * 2 > seen.len();
            let template = multiple_subjects && frequency == seen.len();
            let backed = common && corroborated.contains(term.key.as_str());
            for &(i, j) in postings {
                let anchor = clusters[i].anchor;
                let other = &anchor.terms[j];
                let named = term.named || other.named;
                if !named
                    && common
                    && (!term.phrase || !backed && (term.fragment || j > 1 || template))
                {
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
