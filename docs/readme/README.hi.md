# Bebok 1.17.2

[English](../../README.md) · [Polski](README.pl.md) · [Deutsch](README.de.md) ·
[Español](README.es.md) · [Français](README.fr.md) ·
[Italiano](README.it.md) · [Português](README.pt.md) ·
[Українська](README.uk.md) · **हिन्दी** ·
[日本語](README.ja.md) · [한국어](README.ko.md) ·
[中文](README.zh.md)

> इस अनुवाद में परिचय, सुविधाएँ और त्वरित शुरुआत शामिल हैं। कॉन्फ़िगरेशन,
> प्रोवाइडर सूची, एनवायरनमेंट वेरिएबल और डेवलपर नोट्स
> [अंग्रेज़ी README](../../README.md) में हैं।

Bebok एक लोकल-फ़र्स्ट AI कोडिंग एजेंट है जिसमें बिल्ट-इन IDE है। Rust में लिखा
एक headless इंजन (axum + tokio, HTTP + SSE + WebSocket) सेशन, टूल, अनुमतियाँ,
सब-एजेंट और कॉन्फ़िगरेशन संभालता है; एक हल्का Angular क्लाइंट उसे दिखाता है।
क्लाइंट डेस्कटॉप ऐप (Tauri 2, इंजन sidecar के रूप में शामिल) या ब्राउज़र में
आपके द्वारा शुरू किए गए इंजन के साथ चलता है। सब कुछ आपकी मशीन पर चलता है;
नेटवर्क ट्रैफ़िक केवल आपके कॉन्फ़िगर किए गए LLM प्रोवाइडर तक जाता है (और, चालू
करने पर, साझा सेशन की टनल तक)।

एक ही विंडो में:

- **काम करने वाला एजेंट** - `code` / `ask` / `plan` / `debug` / `orchestrator`
  प्रीसेट, watchdog के साथ समानांतर सब-एजेंट का बेड़ा, असली ब्राउज़र में
  स्वचालित फ़्रंटएंड सत्यापन, बैकग्राउंड डेव सर्वर, SSH, MCP, स्किल और प्लगइन।
- **कोई भी मॉडल** - 13 बिल्ट-इन HTTP प्रोवाइडर (OpenAI, Anthropic, Z.ai, xAI,
  DeepSeek, Google, Mistral, Groq, Qwen, OpenRouter, OpenCode Zen, Ollama,
  GitHub Copilot) और प्रोवाइडर के रूप में एजेंटिक CLI: Claude Code, OpenAI Codex
  CLI, Grok Build और GitHub Copilot CLI, सभी Bebok के अपने टूल से चलते हैं।
- **चारों ओर एक IDE** - एडिटर वाला Explorer, फ़ज़ी ऑटोकम्प्लीट, git gutter, blame,
  Find in Files, PDF/Office व्यूअर और Xdebug डीबगर; पूरा Git पैनल; इंजन के अपने
  टर्मिनल; diff और revert के साथ बदलावों की ट्रैकिंग।
- **नियंत्रण आपके हाथ में** - अनुमति नियम, टूल सुरक्षा स्तर, हर लॉन्च पर नया
  टोकन, पाथ गार्ड, CLI एजेंट डिफ़ॉल्ट रूप से केवल पढ़ते हैं।
- **साथ मिलकर काम** - लिंक या QR कोड से सेशन साझा करें; मेहमान लाइव देखते हैं,
  प्रॉम्प्ट भेजते हैं, आपसे चैट करते हैं और टकराव पर बातचीत के साथ फ़ाइल लॉक पाते हैं।

रोडमैप: Android ऐप (चैट + रिमोट फ़ॉलो) पर काम चल रहा है - अभी कुछ जारी नहीं हुआ है।

## स्क्रीनशॉट

![चैट: टूल कॉल एक-पंक्ति वाली पंक्तियों और समूहों में, टोकन, लागत और सब-एजेंट वाला सेशन पैनल](../screenshots/chat-tool-groups.png)

![Agents पैनल: ऑर्केस्ट्रेटर के लाइव सब-एजेंट, मॉडल, अवधि और टोकन के साथ](../screenshots/agents-panel.png)

![Explorer: git वर्किंग ट्री का Changes व्यू, git gutter मार्कर वाला एडिटर](../screenshots/explorer-changes.png)

![Git पैनल: चैट के पास वर्किंग ट्री, commit, reset और branches](../screenshots/git-panel.png)

![एजेंट द्वारा बदली गई फ़ाइल के diff के साथ Changes पैनल](../screenshots/changes-diff.png)

![सेटिंग्स > Providers: बिल्ट-इन प्रोवाइडर, CLI एजेंट, छिपी हुई API कुंजी](../screenshots/settings-providers.png)

![सेटिंग्स > General: ngrok टनल से सेशन साझा करना और मेहमानों के साथ सहयोग](../screenshots/settings-sharing.png)

![चैट में Share डायलॉग: आमंत्रण की अवधि, मेहमान स्वीकृति, आमंत्रण और मेहमान](../screenshots/share-dialog.png)

![Explorer में फ़ोल्डर का कॉन्टेक्स्ट मेनू](../screenshots/context-menu-explorer.png)

## सुविधाएँ

### चैट
- हर टूल कॉल एक पंक्ति में; लगातार केवल-टूल वाले टर्न जोड़े गए In/Out उपयोग के
  साथ एक समूह में मिल जाते हैं।
- हर टूल कॉल पर सुरक्षा स्तर बिंदु (`safe` / `caution` / `dangerous` /
  `uncategorized`) और लेजेंड।
- कॉन्टेक्स्ट मीटर, “Compact context” बटन और 85 % पर स्वचालित कॉम्पैक्शन।
- स्मार्ट फ़ाइल लिंक और लाइन संदर्भ (`a.rs:23`, `Foo.cs(23,5)`, `a.py#L23`, ...),
  जो Preview या एडिटर में खुलते हैं।
- कोड ब्लॉक, कमांड, पाथ और संदेशों पर कॉपी बटन।
- `ask_user`: एजेंट अनुमान लगाने के बजाय बहुविकल्पीय प्रश्न पूछता है।
- अटैचमेंट: विज़न मॉडल के लिए चित्र, टेक्स्ट फ़ाइलें और दस्तावेज़ (PDF, Word,
  Excel, PowerPoint, ODT, EPUB, RTF)।
- हर सेशन के लिए “thinking” स्तर और पहली बार चलाने पर गाइडेड टूर।

### Explorer (बिल्ट-इन IDE)
- `.gitignore` का सम्मान करने वाला ट्री, Project / Changes व्यू।
- Ctrl+S, परिभाषा पर जाएँ और Go to File वाला एडिटर।
- सिग्नेचर के साथ फ़ज़ी ऑटोकम्प्लीट (`gtUsr` से `getUser` मिलता है)।
- कोड इंडेक्स से रैंक किया गया Find in Files, चुने गए फ़ोल्डरों तक सीमित किया जा सकता है।
- Git gutter, फ़ाइल इतिहास और blame कॉलम।
- PDF और Office फ़ाइलें टेक्स्ट के रूप में।
- **Xdebug** (PHP): ब्रेकपॉइंट, स्टेप-दर-स्टेप, कॉल स्टैक, वेरिएबल, watches,
  ddev / Docker के लिए पाथ मैपिंग और SSH टनल। देखें [docs/xdebug.md](../xdebug.md)।

### पैनल (दाईं दराज़, एकाधिक चयन)
- **Session** - टोकन, कैश, लागत, सब-एजेंट, मॉडल, MCP सर्वर, स्किल।
- **Git** - staged / unstaged / untracked, ahead/behind वाली branches, diff के
  साथ लॉग, commit (amend), reset, stash, checkout, cherry-pick,
  fetch / pull / push, branch ग्राफ़।
- **Explorer**, **Terminal** (इंजन PTY + बैकग्राउंड प्रोसेस), **Agents** (सब-एजेंट
  का लाइव ट्रांसक्रिप्ट), **Changes** (diff और revert), **Preview** (Markdown),
  **Browser**, **Batch**, **Debug**।

### एजेंट और सत्यापन
- प्रीसेट और `*.md` फ़ाइलों में आपके अपने एजेंट (हॉट रीलोड)।
- कॉन्फ़िगर किए गए बेड़े को `fleet` के ज़रिए काम सौंपना, समवर्तीता सीमा, निगरानी
  (`task_status` / `task_wait` / `task_cancel` / `task_report`) और अटके
  सब-एजेंट को फिर से शुरू करने वाला watchdog।
- `Status: PASS` / `FAIL` गेट के साथ स्वचालित फ़्रंटएंड सत्यापन; बिल्ड और टेस्ट
  नीति (`auto` / `ask` / `off`)।
- ब्राउज़र टूल (CDP के ज़रिए Chrome/Edge/Chromium), `browser_solve_captcha`,
  तैयारी की प्रतीक्षा के साथ बैकग्राउंड `bash`, स्थायी `ssh` सेशन, शेड्यूल किए
  गए प्रॉम्प्ट, OpenRouter batch जॉब।

### CLI एजेंट
- प्रोवाइडर के रूप में Claude Code, OpenAI Codex CLI, Grok Build और GitHub
  Copilot CLI (`claude-cli/sonnet`, `codex-cli/<model>`, `copilot-cli/auto`)।
- सेटिंग्स > Providers में पहचान और परीक्षण; प्रबंधित प्रोफ़ाइल हुक के ज़रिए
  Bebok की अनुमतियाँ लागू करती हैं और उसके टूल MCP सर्वर के रूप में देती हैं।
- डिफ़ॉल्ट रूप से केवल पढ़ना; `bypassPermissions` कभी उपयोग नहीं होता।
  विवरण: [docs/cli-agents.md](../cli-agents.md)।

### सेशन साझा करना और सहयोग
- ngrok टनल के ज़रिए QR कोड वाला आमंत्रण लिंक (समाप्ति, मेहमान स्वीकृति, रद्द करना)।
- मेहमान ब्राउज़र में या Bebok में (`bebok://join/...`) देखते हैं।
- “Let guests collaborate”: उपस्थिति, फ़ाइल लॉक, होस्ट/मेहमान चैट और दो एजेंट
  एक ही फ़ाइल चाहें तो बातचीत।
- लिंक सार्वजनिक है - गोपनीय जानकारी वाला सेशन साझा न करें।

### प्रोजेक्ट, प्रोवाइडर, सुरक्षा और अन्य
- समूहों वाली प्रोजेक्ट रजिस्ट्री, git worktree में सेशन।
- models.dev कैटलॉग पर आधारित प्रोवाइडर सेटिंग्स, GitHub Copilot लॉगिन,
  backoff के साथ पुनः प्रयास, प्रति सेशन लागत।
- एक्सेस टोकन, पाथ गार्ड, गोपनीय जानकारी छिपाना, अनुमति नियम।
- लोकल कोड इंडेक्स (tantivy), AST खोज, निर्भरता ग्राफ़, कोड मैप।
- MCP सर्वर मोड: `bebok-server mcp --project <dir>`।
- आँकड़े, Debug व्यू, स्किल, प्लगइन, ब्राउज़र एक्सटेंशन, स्वचालित अपडेट,
  12 भाषाओं में इंटरफ़ेस।

## डाउनलोड (1.17.2)

रिलीज़ पेज: <https://github.com/henrykbrzoska/bebok/releases/tag/1.17.2>
(चेकसम `SHA256SUMS.txt` में)। Windows x64, Linux x64 (deb, AppImage, पोर्टेबल)
और macOS (Apple silicon, Intel) के इंस्टॉलर, साथ ही अलग `bebok-server`। बिल्ड
**साइन नहीं किए गए** हैं: macOS पर राइट-क्लिक > Open; Windows पर
“More info” > “Run anyway”।

## त्वरित शुरुआत (सोर्स से)

आवश्यकताएँ: Rust >= 1.88, Node.js 22 (>= 20) + npm, और डेस्कटॉप ऐप के लिए
Tauri 2 की सिस्टम निर्भरताएँ ([tauri.app](https://tauri.app/start/prerequisites/))।

```bash
npm run doctor                    # टूल और निर्भरताएँ जाँचता है
npm run full-build-dev -- --open  # इंजन (debug) + ng serve, ब्राउज़र पहले से जुड़ा
npm run full-build-app            # इंजन release + sidecar + इस OS के लिए Tauri पैकेज
```

## लाइसेंस

AGPL-3.0-or-later - देखें [LICENSE](../../LICENSE)।
