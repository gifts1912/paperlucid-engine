# PaperLucid Engine

A modified version of [BabelDOC](https://github.com/funstory-ai/BabelDOC), the PDF translation engine by funstory-ai and contributors, adapted for translating English research papers into Chinese.

- **Based on**: BabelDOC v0.8.2 (commit `9db85ba`), with its full commit history kept in this repository.
- **License**: [AGPL-3.0](../LICENSE), the same as BabelDOC.
- **What was changed, and when**: [MODIFICATIONS.md](../MODIFICATIONS.md).
- **Not affiliated**: this is an independent project. It is not made, reviewed or endorsed by funstory-ai or Immersive Translate. Please do not report problems with this version to BabelDOC.

**Status (2026-12-23)**: work has just started. The engine code is still identical to BabelDOC v0.8.2, and there is no release yet. If you need a PDF translator today, use BabelDOC itself.

The engine is a stand-alone program. It reads a PDF, asks an OpenAI-compatible endpoint that you choose to translate the text, and writes a bilingual PDF and a translated PDF. For usage and building from source, see the [original README](../README.md) and [docs/DEVELOPMENT.md](../docs/DEVELOPMENT.md).

---

# PaperLucid 引擎

本仓库是 [BabelDOC](https://github.com/funstory-ai/BabelDOC) 的修改版，用来把英文论文翻译成中文。BabelDOC 是 funstory-ai 和众多贡献者开发的 PDF 翻译引擎。

- **来源**：BabelDOC v0.8.2（提交 `9db85ba`），保留了它的全部提交历史。
- **许可**：[AGPL-3.0](../LICENSE)，与 BabelDOC 相同。
- **改了什么、什么时候改的**：见 [MODIFICATIONS.md](../MODIFICATIONS.md)。
- **没有隶属关系**：这是独立项目，不由 funstory-ai 或沉浸式翻译制作、审核或背书。这个版本的问题请不要反馈给 BabelDOC。

**现状（2026-12-23）**：刚开始开发，引擎代码仍与 BabelDOC v0.8.2 相同，也没有发布版本。现在就要翻译 PDF，请直接使用 BabelDOC。

引擎可以单独运行：读入 PDF，请你指定的 OpenAI 兼容接口翻译文字，再写出双语对照 PDF 和译文 PDF。用法和编译方法见[原版说明](../README_zh.md)与 [docs/DEVELOPMENT.zh.md](../docs/DEVELOPMENT.zh.md)。
