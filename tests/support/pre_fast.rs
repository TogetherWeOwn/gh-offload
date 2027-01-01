pub fn workflow(current: &str) -> String {
    let before_fast = current.split_once("      fast:\n").unwrap().0;
    let after_fast = current.split_once("      timeout_minutes:\n").unwrap().1;
    let previous = format!("{before_fast}      timeout_minutes:\n{after_fast}")
        .lines()
        .filter(|line| !line.contains("FAST:") && !line.contains("[[ \"$FAST\" == false"))
        .collect::<Vec<_>>()
        .join("\n");
    let (before_args, rest) = previous.split_once("          if [[ \"$FAST\"").unwrap();
    let (_, after_args) = rest.split_once("          started=").unwrap();
    format!("{before_args}          started={after_args}\n")
        .replace(" -- \"$PROMPT\"", " \"$PROMPT\"")
}
