use regex::RegexSet;
use std::sync::LazyLock;

pub(super) static DECORATOR: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
    r#"(?i)app\.(get|post|put|delete|patch|route|websocket|on_event)"#,
    r#"(?i)router\.(get|post|put|delete|patch|route)"#,
    r#"(?i)blueprint\.(route|before_request|after_request)"#,
    r#"(?i)(before|after)_(request|response)"#,
    r#"(?i)click\.(command|group)"#,
    r#"(?i)\w+\.(command|group)\b"#,
    r#"(?i)(field|model)_(serializer|validator)"#,
    r#"(?i)(celery\.)?(task|shared_task|periodic_task)"#,
    r#"(?i)receiver"#,
    r#"(?i)api_view"#,
    r#"(?i)\baction\b"#,
    r#"pytest\.(fixture|mark)"#,
    r#"(?s)^(?:[\w.]+\.)?(?:Test|TestFactory|TestTemplate|ParameterizedTest|RepeatedTest|BeforeEach|AfterEach|BeforeAll|AfterAll|Before|After|BeforeClass|AfterClass|BeforeMethod|AfterMethod|BeforeSuite|AfterSuite|BeforeTest|AfterTest|BeforeGroups|AfterGroups|DataProvider)(?:\s*\(.*)?$"#,
    r#"(?i)(override_settings|modify_settings)"#,
    r#"(?i)(event\.)?listens_for"#,
    r#"(?i)(Get|Post|Put|Delete|Patch|RequestMapping)Mapping"#,
    r#"(?i)(Scheduled|EventListener|Bean|Configuration)"#,
    r#"(?i)KafkaListener"#,
    r#"(?i)(WorkflowMethod|ActivityMethod)"#,
    r#"(?i)(Component|Injectable|Controller|Module|Guard|Pipe)"#,
    r#"(?i)(Subscribe|Mutation|Query|Resolver)"#,
    r#"(app|router)\.(get|post|put|delete|patch|use|all)\b"#,
    r#"(?i)(HiltViewModel|AndroidEntryPoint|Inject)"#,
    r#"(?i)\w+\.(tool|tool_plain|system_prompt|result_validator)\b"#,
    r#"^tool\b"#,
    r#"(?i)\w+\.(middleware|exception_handler|on_exception)\b"#,
    r#"(?i)\w+\.route\b"#,
]).expect("valid built-in patterns")
});
pub(super) static ENTRY: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
    r#"^main$"#,
    r#"^__main__$"#,
    r#"^test_"#,
    r#"^Test[A-Z]"#,
    r#"^on_"#,
    r#"^handle_"#,
    r#"^handler$"#,
    r#"^handle$"#,
    r#"^lambda_handler$"#,
    r#"^upgrade$"#,
    r#"^downgrade$"#,
    r#"^lifespan$"#,
    r#"^get_db$"#,
    r#"^on(Create|Start|Resume|Pause|Stop|Destroy|Bind|Receive)"#,
    r#"^do(Get|Post|Put|Delete)$"#,
    r#"^do_(GET|POST|PUT|DELETE|PATCH|HEAD|OPTIONS)$"#,
    r#"^log_message$"#,
    r#"^(middleware|errorHandler)$"#,
    r#"^ng(OnInit|OnChanges|OnDestroy|DoCheck|AfterContentInit|AfterContentChecked|AfterViewInit|AfterViewChecked)$"#,
    r#"^(transform|writeValue|registerOnChange|registerOnTouched|setDisabledState)$"#,
    r#"^(canActivate|canDeactivate|canActivateChild|canLoad|canMatch|resolve)$"#,
    r#"^(componentDidMount|componentDidUpdate|componentWillUnmount|shouldComponentUpdate|render)$"#,
]).expect("valid built-in patterns")
});
pub(super) static PHP_ENTRY: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([r#"^(boot|register)$"#, r#"^__invoke$"#]).expect("valid built-in patterns")
});
const SECURITY: &[&str] = &[
    "admin",
    "auth",
    "connect",
    "credential",
    "crypt",
    "decrypt",
    "encrypt",
    "execute",
    "hash",
    "http",
    "login",
    "password",
    "permission",
    "privilege",
    "query",
    "request",
    "sanitize",
    "secret",
    "session",
    "sign",
    "socket",
    "sql",
    "token",
    "validate",
    "verify",
];
static KEYWORDS: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::RegexBuilder::new(&SECURITY.join("|"))
        .case_insensitive(true)
        .unicode(false)
        .build()
        .expect("fixed security terms")
});

pub(super) fn sensitive_file(repo: Option<&std::path::Path>, file: &str) -> bool {
    // A checkout under e.g. "design-system" must not match "sign" for every node.
    repo.and_then(|root| std::path::Path::new(file).strip_prefix(root).ok())
        .and_then(|path| path.to_str())
        .is_some_and(|path| KEYWORDS.is_match(path))
}

pub(super) fn sensitive_symbol(file: &str, qualified: &str, name: &str) -> bool {
    let symbol = qualified.strip_prefix(file).unwrap_or(name);
    KEYWORDS.is_match(symbol) || (!symbol.ends_with(name) && KEYWORDS.is_match(name))
}

pub fn security_sensitive(repo: &std::path::Path, file: &str, qualified: &str, name: &str) -> bool {
    sensitive_symbol(file, qualified, name) || sensitive_file(Some(repo), file)
}

pub(super) const COMMON_WORDS: &[&str] = &[
    "add", "all", "and", "assert", "at", "be", "build", "by", "create", "delete", "do", "expect",
    "expected", "for", "from", "get", "given", "has", "if", "in", "init", "is", "it", "main",
    "make", "my", "new", "none", "not", "of", "on", "raise", "raises", "remove", "return",
    "returns", "run", "self", "set", "should", "test", "tests", "that", "the", "then", "this",
    "to", "update", "when", "with",
];
