# Modifications

This program is a modified version of [BabelDOC](https://github.com/funstory-ai/BabelDOC), Copyright (C) funstory-ai and contributors. The modifications are Copyright (C) 2026 Zhiyuan Vision. The whole work, including the modifications, is released under the GNU Affero General Public License, version 3 (see [LICENSE](LICENSE)). It comes with no warranty.

本程序是 BabelDOC 的修改版。整个程序（包括修改部分）按 GNU Affero 通用公共许可证第 3 版发布，不提供任何担保。

Base version / 基于版本: BabelDOC v0.8.2, commit `9db85ba`.

Every change to the program is listed here with its date. 对程序的每处修改都按日期列在这里。

| Date / 日期 | Change / 修改 |
| --- | --- |
| 2026-12-23 | Added this file and `.github/README.md`. No change to the program itself. 新增本文件和 `.github/README.md`，程序本身没有改动。 |
| 2026-12-23 | Removed `.github/dependabot.yml`; dependencies are updated by hand after testing. No change to the program itself. 去掉依赖自动更新配置，改为测试后手动升级；程序本身没有改动。 |
| 2026-12-23 | Abbreviations stay as they are: the term extraction no longer guesses an expansion, and an abbreviation that the paper defines keeps its letters in the translation. 缩写保持原样：抽取术语时不再猜测缩写的全称，论文里定义过的缩写在译文中保留原字母。 |
| 2026-12-23 | Inline formulas are kept in one piece: variables, brackets, function names and accents join the symbols beside them, letters taken by a neighbouring box return to their line, and wide symbols get their full width. 行内公式保持完整：变量、括号、函数名、重音并入相邻的符号；被旁边框抢走的字母归回原行；宽符号按完整宽度排版。 |
| 2026-12-23 | Program listings and algorithms stay as printed instead of being joined into one paragraph and translated. 代码和算法块按原样保留，不再并成一段去翻译。 |
| 2026-12-23 | Dropped scikit-learn, scikit-image and scipy; the two functions that were used are now in the program and give the same results. 去掉 scikit-learn、scikit-image、scipy，用到的两个函数改为自带实现，结果一致。 |
| 2026-12-23 | Simplified Chinese output loads only its own and the Latin fonts; characters that they lack come from the fallback font. 简体中文只加载简中和西文字体，缺的字由备用字体补。 |
| 2026-12-23 | Added `babeldoc/tools/job.py`, which translates one PDF as a child process and reports progress as lines of JSON. 新增 `babeldoc/tools/job.py`：以子进程翻译一篇 PDF，逐行输出 JSON 进度。 |
| 2026-12-23 | Wide hats and other accents stay beside their letter, also when the file draws them several glyphs away. 宽尖帽等重音跟着所属字母走，即使文件里两者隔了几个字。 |
| 2026-12-23 | A translation that lost a formula is requested again, up to three times, and then the paragraph keeps its original text; formulas that the model moved into a style tag are taken out again instead of disappearing. 译文丢了公式时自动重译，最多三次，仍然丢失就保留这一段的原文；被模型挪进样式标签里的公式会取出来，不再消失。 |
| 2026-12-23 | Reference lists stay as printed and are not sent to the model; their heading and the sections after them are still translated. 参考文献按原样保留，不发给模型；标题和后面的章节照常翻译。 |
| 2026-12-23 | Numbered and bulleted lists are split into their items; short Chinese paragraphs that do not fit use closer lines before smaller letters. 编号和项目符号列表按条分开；短段落放不下时，先收紧行距，再缩小字号。 |
| 2026-12-23 | Translated text is drawn above the filled backgrounds that belong to its paragraph; Word draws them between the letters, and they used to hide part of the translation. 译文画在本段的底色块之上；Word 会在写字中途画这些底块，以前会盖住一部分译文。 |
| 2026-12-23 | Failed requests are reported: when more than a tenth of the text was not translated, the translation ends with an error and without a PDF, and the command line returns 1; otherwise the result names the pages whose paragraphs keep their original text. 请求失败会如实报告：超过一成的文字没翻成就报错、不生成 PDF，命令行返回 1；没超过时，结果里列出哪些页有段落保留了原文。 |
| 2026-12-24 | Text at any angle other than horizontal or 90 degrees, such as slanted axis labels, is drawn as printed instead of being dropped; it is not translated. 斜排（以及倒排、向下竖排）的文字按原样画出，不再丢掉；这些字不翻译。 |
| 2026-12-24 | Pages with a /Rotate of 90 or 270 degrees keep their contents in place; the page box used to be swapped, which moved the text off the page. 设了 90 或 270 度旋转的页面，内容留在原位；以前页面范围的坐标被对调，文字会移出页面，整页空白。 |
| 2026-12-24 | Translations in charts with Type3 fonts (the matplotlib default) use the real letter size; they were up to 1.6 times too large and got cut off at the edge of the chart. 使用 Type3 字体（matplotlib 默认）的图表里，译文按真实字号排；以前最多偏大 1.6 倍，会在图的边缘被切掉。 |
| 2026-12-24 | Pages whose text runs sideways, such as wide tables on landscape pages, are translated: the page is turned upright for the translation and turned back in the finished files. 文字横放的页面（如横向的宽表格）现在也翻译：先把页面转正，翻完再转回原样。 |
| 2026-12-24 | The links of the original PDF work in the translation: each one moves to the words that belong to it, such as the number of a reference or figure, or the name and year of a citation. In the side-by-side file both halves have links. They used to be removed. Links are not restored in files with alternating pages. 原文 PDF 里的链接在译文里可以点：每个链接移到译文中对应的字上，如文献和图表编号、作者和年份；双语对照文件左右两半都有。以前链接全部被删掉。原文和译文交替成页的文件里仍没有链接。 |
| 2026-12-24 | Small drawings between the words of a line, such as the ORCID sign or the envelope behind an author's name, move with the translated text, together with the raised number behind them and their link; they used to stay in place and cover other words. Drawings inside of figures and tables stay in place. 行内的小图形（如作者名后的 ORCID 标志、信封）连同后面的上标和链接一起随译文移动；以前留在原处，会压住别的字。图和表格里的图形不动。 |
| 2026-12-24 | The names of the authors, their affiliations and e-mail addresses stay as printed and are not sent to the translator: between the title and the abstract, in footnotes, in lists at the end of the paper, and in the head of the pages. 作者名、单位和邮箱保留原文，不发给翻译模型：包括标题与摘要之间、页脚注、论文末尾的名单和页眉。 |
| 2026-12-24 | Labels and cells of tables use the free space beside them, up to the next line, box or text, before their letters get smaller; numbers without a letter, such as "12 (5%)", and names that come back with other punctuation only stay as printed. 图中标签和表格格子先用旁边的空位（到最近的线、框或文字为止），不够才缩小字号；没有字母的数字（如 “12 (5%)”）和只换了标点的译文保留原样。 |
| 2026-12-24 | Text that gets lost is found and reported: a translation that is much too short is requested again, and the original text is kept when that does not help; rare variants of a letter are printed in their usual form. The result lists the pages with original text, the paragraphs with less than 70 percent of their font size, and letters that no font has. 丢字会被发现并报告：译文明显过短时重新请求，仍然过短就保留原文；生僻的兼容字形换成常用字形。结果里列出保留原文的页、字号低于原文 70% 的段落，以及没有字体可用的字。 |
| 2026-12-24 | A paragraph that a column or page break cuts in the middle of a sentence is translated as one text, over several columns if needed, and each part stays in its place; the translator may move words over the cut. Style tags that belong to the other part are removed. 被分栏或分页从句子中间切断的段落作为一整段翻译（可连续跨几栏），译文仍各放各处，断口处的词可以前后挪动；混入另一半的格式标记会去掉。 |
| 2026-12-24 | The text of a table is translated in one request that gives the place of each line, so the same words and labels of the same kind are treated alike; short words such as "None" are translated too, and entries of the automatic glossary that only keep a word are not used there. The text inside figures stays as printed, except captions such as "(a) ..."; the option `translate_figure_text` translates it. 一张表的文字一次翻译，并给出每行的位置，同样的词和同类标签处理一致；“None”这类短词也译，自动术语表里“保留原文”的条目不用于表格。图里的文字保留原文，“(a) ……”这类小标题照译；打开 `translate_figure_text` 则翻译图中文字。 |
| 2026-12-24 | The job also writes `<name>.paragraphs.json`, with the original text, the translation, the kind and the place of every paragraph, for programs that show both side by side; it accepts a glossary as a CSV file. 任务接口另外输出 `<文件名>.paragraphs.json`，写明每一段的原文、译文、类型和位置，供对照阅读的程序使用；并可传入 CSV 术语表。 |
| 2026-12-24 | The narrowest space of a line is no longer lost, and names that keep their original letters get a space where the original breaks the line, as in "Lewis et al.". 一行里最窄的空格不再丢失；保留原文的人名在原文换行处补上空格，如“Lewis et al.”。 |
| 2026-12-24 | The end or the beginning of a line that the layout model leaves out goes back to its line, so a title is translated as a whole; a heading of its own line, in another font than the text below, is a paragraph of its own. 版面识别漏掉的行首、行尾归还原来那一行，标题作为一整句翻译；独占一行且字体与下文不同的小标题单独成段。 |
| 2026-12-24 | In `<name>.paragraphs.json`, a hyphen at the end of a line stays when it belongs to the word, as in "temporal-aware", judged by the other words of the paper. `<文件名>.paragraphs.json` 里，行尾的连字符若属于单词本身（如“temporal-aware”）就保留，依据是论文其他地方的写法。 |
| 2026-12-24 | The rest of a word that a column break cuts, such as "erties", is removed when the translator copies it. 被分栏切断的半个词（如“erties”）若被模型照抄进译文，会自动去掉。 |
