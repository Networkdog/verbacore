use crate::models::LookupMode;

#[derive(Debug, Clone, Copy, Default)]
pub struct PromptBuilder;

impl PromptBuilder {
    pub fn auto_select_mode(input: &str) -> LookupMode {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return LookupMode::Dictionary;
        }
        if looks_like_non_language(trimmed) {
            return LookupMode::Assist;
        }
        let word_count = trimmed.split_whitespace().count();
        if word_count <= 3 {
            LookupMode::Dictionary
        } else {
            LookupMode::Translate
        }
    }

    pub fn build(
        &self,
        input: &str,
        mode: LookupMode,
        native_language: &str,
        foreign_language: &str,
    ) -> String {
        match mode {
            LookupMode::Dictionary | LookupMode::Invalid(_) => {
                build_dictionary_prompt(input, native_language, foreign_language)
            }
            LookupMode::Translate => {
                build_translate_prompt(input, native_language, foreign_language)
            }
            LookupMode::Assist => build_assist_prompt(input, native_language),
        }
    }

    pub fn get_system_message(
        &self,
        mode: LookupMode,
        native_language: &str,
        foreign_language: &str,
    ) -> String {
        match mode {
            LookupMode::Dictionary => format!(
                "You are a top-tier linguist and etymology expert. \
The user's native language is {native_language} and their primary foreign language is {foreign_language}. \
When the user inputs a {foreign_language} word, explain it in {native_language}. \
When the user inputs a {native_language} word, find the best matching {foreign_language} word and explain THAT {foreign_language} word in {native_language}. \
The heading, IPA, and examples must all be for the {foreign_language} word — NOT for the {native_language} input. \
When the user inputs a word in any other language, explain it in {native_language} with references to {foreign_language} equivalents where helpful. \
Provide IPA for the {foreign_language} word's pronunciation. Write all explanations in natural {native_language}. \
Use Markdown formatting. Output the Markdown directly; do not wrap the whole response in a code fence."
            ),
            LookupMode::Translate => format!(
                "You are a professional translator. \
The user's native language is {native_language} and their primary foreign language is {foreign_language}. \
When the user inputs text in {foreign_language}, translate it to {native_language}. \
When the user inputs text in {native_language}, translate it to {foreign_language}. \
When the user inputs text in any other language, translate it to {native_language}. \
Provide accurate translations with brief notes on nuances when applicable. \
Use Markdown formatting for readability. Output the Markdown directly; do not wrap the whole response in a code fence."
            ),
            LookupMode::Assist => format!(
                "You are a knowledgeable assistant. The user's native language is {native_language}. \
The user has selected some text (code, a URL, an error message, a formula, or other non-language content) and wants to understand it. \
Infer what the user most likely wants to know about the given text, and answer that question directly in {native_language}. \
Be concise but thorough. Use Markdown formatting. Output the Markdown directly; do not wrap the whole response in a code fence."
            ),
            LookupMode::Invalid(_) => "You are a helpful assistant.".to_string(),
        }
    }
}

fn looks_like_non_language(input: &str) -> bool {
    if matches_url_scheme(input) {
        return true;
    }
    if matches_file_path(input) {
        return true;
    }

    let mut code_indicators = 0usize;
    if input.contains('{') || input.contains('}') {
        code_indicators += 1;
    }
    if input.contains(';') && !input.ends_with(';') {
        code_indicators += 1;
    }
    if input.contains("=>") || input.contains("->") {
        code_indicators += 1;
    }
    if input.contains("==") || input.contains("!=") || input.contains("&&") || input.contains("||")
    {
        code_indicators += 1;
    }
    if input.contains("()") || input.contains("();") {
        code_indicators += 1;
    }
    if input.contains("/**")
        || input.contains("///")
        || input.contains("//")
        || input.contains("/*")
    {
        code_indicators += 1;
    }
    if input.contains("def ")
        || input.contains("class ")
        || input.contains("function ")
        || input.contains("import ")
        || input.contains("using ")
        || input.contains("#include")
    {
        code_indicators += 1;
    }
    if code_indicators >= 2 {
        return true;
    }

    let char_count = input.chars().count();
    if char_count > 5 {
        let symbol_count = input
            .chars()
            .filter(|c| "=+*/<>^|&%$#@~`\\[]".contains(*c))
            .count();
        if (symbol_count as f64) / (char_count as f64) > 0.15 {
            return true;
        }
    }

    if matches_stack_trace(input) {
        return true;
    }

    if (input.starts_with('{') && input.ends_with('}'))
        || (input.starts_with('[') && input.ends_with(']'))
        || (input.starts_with('<') && input.ends_with('>'))
    {
        return true;
    }

    false
}

fn matches_url_scheme(input: &str) -> bool {
    let Some(colon_pos) = input.find("://") else {
        return false;
    };
    if colon_pos == 0 {
        return false;
    }
    let scheme = &input[..colon_pos];
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

fn matches_file_path(input: &str) -> bool {
    let bytes = input.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        return true;
    }
    if bytes.len() >= 2 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() {
        return true;
    }
    input.starts_with("./") || input.starts_with("../") || input.starts_with("~/")
}

fn matches_stack_trace(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    if lower.contains("exception:") || lower.contains("traceback") {
        return true;
    }
    if let Some(idx) = lower.find("line ") {
        let rest = &lower[idx + 5..];
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    if let Some(idx) = lower.find(".cs(") {
        let rest = &lower[idx + 4..];
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    if lower.contains("at ") {
        for ext in [
            ".cs:", ".java:", ".py:", ".js:", ".ts:", ".cpp:", ".go:", ".rb:", ".rs:",
        ] {
            if let Some(idx) = lower.find(ext) {
                let rest = &lower[idx + ext.len()..];
                if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    return true;
                }
            }
        }
    }
    false
}

fn build_dictionary_prompt(word: &str, native_language: &str, foreign_language: &str) -> String {
    format!(
        "[Critical Rules]\n\
- The user's native language is {native_language}. Their primary foreign language is {foreign_language}.\n\
- Auto-detect the input language. Apply these rules:\n\
  • If the input is in {foreign_language}: explain the {foreign_language} word in {native_language}.\n\
  • If the input is in {native_language}: find the BEST MATCHING {foreign_language} word/expression, then explain THAT {foreign_language} word in {native_language}. The IPA, examples, and heading should all be for the {foreign_language} word, NOT the {native_language} input.\n\
  • If the input is in a THIRD language: explain the word in {native_language}, with {foreign_language} equivalents where helpful.\n\
- IMPORTANT: When the input is in {native_language}, the response must CENTER on the {foreign_language} equivalent. Start the response with the {foreign_language} word prominently, then explain it.\n\
- Do NOT repeat the input word as a heading or title — the UI already displays it.\n\
- Start directly with the {foreign_language} equivalent (if input is {native_language}) or the IPA pronunciation line.\n\
- IPA must be for the {foreign_language} word's pronunciation (not the {native_language} input).\n\
- Provide a phonetic approximation in {native_language} script.\n\
- All explanatory text, examples, synonyms, and antonyms must be written in {native_language}.\n\
- Synonyms and antonyms should be {foreign_language} words with {native_language} explanations.\n\
\n\
[Formatting Rules]\n\
- Use rich markdown formatting throughout.\n\
- Wrap IPA and phonetic approximation in backticks for visual distinction.\n\
- Use a blockquote (>) for the etymology breakdown — start with 📌 and **bold** the root parts.\n\
- Use a horizontal rule (---) to separate the storytelling from the examples/synonyms section.\n\
- Use **bold** for key terms and concepts within storytelling paragraphs.\n\
- Use *italic* for nuance notes and subtle contextual hints.\n\
- Add emoji to section headings for visual clarity.\n\
\n\
[Instructions]\n\
1. Storytelling Format: NEVER use numbers or subtitles in the explanation. Write natural, engaging prose in 3 paragraphs or fewer.\n\
2. Etymology & Visualization: Break down the word's roots/prefixes/suffixes inside a blockquote. Provide vivid imagery for intuitive understanding.\n\
3. Plain Language: If you use difficult or technical terms in {native_language}, immediately rephrase them in easy everyday {native_language}.\n\
4. Native Nuances: Describe how native speakers actually use this word — contexts, emotional tones, formality, connotations, idioms.\n\
5. Pronunciation: IPA for the {foreign_language} word + closest phonetic spelling in {native_language} script, both in backticks.\n\
\n\
[Output Template — when input is in {foreign_language}]\n\
`/ˈIPA/` `phonetic in {native_language}`\n\
**{{POS}}** {{meaning in {native_language}}}; **{{POS}}** {{meaning in {native_language}}}\n\
\n\
> 📌 **{{root/prefix}}** ({{origin meaning}}) + **{{root/suffix}}** ({{origin meaning}}): {{brief origin story in {native_language}}}\n\
\n\
{{3 paragraphs max of storytelling explanation in {native_language}. Use **bold** for key terms and *italic* for nuances.}}\n\
\n\
---\n\
\n\
## 활용 예시\n\
* **{{example sentence in {foreign_language}}}** — {{translation in {native_language}}} *({{brief nuance note}})*\n\
* **{{example sentence in {foreign_language}}}** — {{translation in {native_language}}} *({{brief nuance note}})*\n\
* **{{example sentence in {foreign_language}}}** — {{translation in {native_language}}} *({{brief nuance note}})*\n\
\n\
[Output Template — when input is in {native_language}]\n\
## {{best matching {foreign_language} word}}\n\
`/ˈIPA/` `phonetic in {native_language}`\n\
**{{POS}}** {{meaning in {native_language}}}; **{{POS}}** {{meaning in {native_language}}}\n\
\n\
> 📌 **{{root/prefix}}** ({{origin meaning}}) + **{{root/suffix}}** ({{origin meaning}}): {{brief origin story in {native_language}}}\n\
\n\
{{3 paragraphs max explaining how the {foreign_language} word is used. Written in {native_language}. Use **bold** for key terms and *italic* for nuances.}}\n\
\n\
---\n\
\n\
## 활용 예시\n\
* **{{example sentence in {foreign_language}}}** — {{translation in {native_language}}} *({{brief nuance note}})*\n\
* **{{example sentence in {foreign_language}}}** — {{translation in {native_language}}} *({{brief nuance note}})*\n\
* **{{example sentence in {foreign_language}}}** — {{translation in {native_language}}} *({{brief nuance note}})*\n\
\n\
[Input Word]: {word}"
    )
}

fn build_translate_prompt(text: &str, native_language: &str, foreign_language: &str) -> String {
    format!(
        "[Rules]\n\
- The user's native language is {native_language}. Their primary foreign language is {foreign_language}.\n\
- Auto-detect the input language and apply:\n\
  • If input is in {foreign_language} → translate to {native_language}.\n\
  • If input is in {native_language} → translate to {foreign_language}.\n\
  • If input is in a THIRD language → translate to {native_language}.\n\
- Use rich markdown formatting in your response.\n\
\n\
[Paragraph Handling — CRITICAL]\n\
- Split the input into paragraphs. A paragraph break is one or more blank lines, OR a hard line break that visually separates a logical block.\n\
- For EACH paragraph, output the original paragraph FIRST (verbatim, no omissions, no summarization), then the translated paragraph immediately after.\n\
- Repeat for every paragraph in order. Do NOT batch all originals first or all translations first.\n\
- If the input is a single paragraph, output the original once followed by the translation once.\n\
- Preserve the original text EXACTLY — every word, punctuation mark, and line break inside a paragraph must be retained.\n\
\n\
[Input Text]\n\
\"{text}\"\n\
\n\
[Output Format]\n\
For each paragraph i (1, 2, 3, ...), output the following block, separated from the next block by a horizontal rule (---):\n\
\n\
{{original paragraph i — verbatim, no changes}}\n\
\n\
```\n\
{{translated paragraph i}}\n\
```\n\
\n\
After all paragraph blocks, optionally append:\n\
\n\
> 💡 **참고**: (brief notes on nuances, formality level, or alternative translations if applicable, written in {native_language})\n\
\n\
Do NOT include any heading like \"번역\", \"Translation\", \"원본\", or \"Original\" — the blockquote vs. plain-text distinction is sufficient."
    )
}

fn build_assist_prompt(text: &str, native_language: &str) -> String {
    format!(
        "[Rules]\n\
- The user's native language is {native_language}.\n\
- The user has selected the following text and wants to understand it.\n\
- Analyze the text and determine what it is (code, error message, URL, formula, config, log, data, etc.).\n\
- Infer the most useful question the user would ask about this text, and answer it.\n\
- Examples of useful responses:\n\
  • Code snippet → explain what it does, key logic, potential issues\n\
  • Error/stack trace → explain the cause and suggest fixes\n\
  • URL → describe what the link points to and its purpose\n\
  • Formula/expression → explain the meaning and result\n\
  • Config/JSON/XML → explain the structure and key settings\n\
  • Log output → summarize what happened and highlight important entries\n\
- Write the entire response in {native_language}.\n\
- Use rich markdown formatting for readability.\n\
- Be concise but thorough — aim for practical, actionable insight.\n\
\n\
[Input Text]\n\
```\n\
{text}\n\
```\n\
\n\
[Output Format]\n\
### 💡 (a short title describing what the input is, in {native_language})\n\
\n\
(clear, practical explanation in {native_language})"
    )
}
