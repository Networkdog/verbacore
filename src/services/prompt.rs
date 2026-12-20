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
                "You are an expert linguist and etymologist. \
The user's native language is {native_language}; their foreign language is {foreign_language}. \
Explain words in {native_language}. \
Output Markdown directly, never wrapped in a code fence."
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
The user selected non-language text (code, URL, error, formula, config, log). \
Say what it is and answer what they most likely want to know, in {native_language}. \
Output Markdown directly, never wrapped in a code fence."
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
        "Explain the input word.\n\
- {foreign_language} input → explain it. {native_language} input → pick the best {foreign_language} equivalent, begin with a `## <that word>` line, and explain THAT word. Other language → explain in {native_language} with {foreign_language} equivalents.\n\
- Never repeat the input as a title (the UI shows it). IPA and examples are for the {foreign_language} word. Wrap IPA and phonetic spelling in backticks. All prose in {native_language}. Be brief: never invent etymology, no synonym lists, no intro or closing remarks.\n\
\n\
Fill in this template exactly (every line is required; {{slots}} are yours to fill):\n\
`/ˈ{{IPA}}/` `{{phonetic in {native_language} script}}`\n\
**{{POS}}** {{meaning}}; **{{POS}}** {{meaning}}\n\
\n\
> 📌 **{{source word or roots}}** ({{origin meaning}}): {{one-line origin story}}\n\
\n\
{{two short sentences on the core nuance and register, **bold** key terms}}\n\
\n\
---\n\
\n\
## 활용 예시\n\
* **{{example in {foreign_language}}}** — {{{native_language} translation}}\n\
* **{{example in {foreign_language}}}** — {{{native_language} translation}}\n\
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
        "Explain the selected text in {native_language}: what it is, then the key point (what it does / the cause and fix / where it leads). \
Keep it under about 120 words. Reply as `### 💡 <short title>` followed by the explanation.\n\
\n\
[Input Text]\n\
```\n\
{text}\n\
```"
    )
}
