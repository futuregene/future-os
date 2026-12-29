# 技能(Skills)

技能是给 Agent 的能力包，不需要切换会话模式。

从左栏打开 **Skills** 即可浏览和管理技能。

---

## 浏览与安装

Skills 页有两个标签:

- **Installed(已安装)** —— agent 当前可用的技能。
- **All(全部)** —— 可安装的完整目录。(需要联网。)

用**分类**下拉和**搜索**框查找技能。每个技能会显示名称、描述、版本和分类。点 **Install** 安装,点 **Uninstall** 移除。

---

## 选择和恢复技能

技能名称、版本和分类以**全部**页为准，不同安装的目录可能不同。例如，可以搜索浏览器操作、文献检索或演示文稿制作。命令行用 `future skills list --json` 查看目录和安装状态。

`future init` 和 `future skills install-builtin` 只补装没有安装或卸载记录的内置技能。要恢复主动卸载过的技能，在**全部**页重新安装，或运行 `future skills install <name>`。

## 如何使用技能

直接描述任务，Agent 可按需选用已安装的技能。也可在消息中写 `/技能名` 明确指定，例如安装了 `future-goal` 后使用 `/future-goal`。

技能沿用会话权限，不构成独立安全边界。是否审批取决于所选模式与规则，桌面默认是完全访问模式。见 [[审批与沙箱|Sandbox]] 和 [[使用 FutureOS|Using-FutureOS]]。

---

## 另见

- [[使用 FutureOS|Using-FutureOS]] —— 批准机制。
- [[命令行工具(future)|CLI]] —— 从命令行管理技能。
