package workbench

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/1lck/Lithe-IDEA/desktop/internal/agents"
	"github.com/1lck/Lithe-IDEA/desktop/internal/core"
	"github.com/1lck/Lithe-IDEA/desktop/internal/loginenv"
	"github.com/1lck/Lithe-IDEA/desktop/internal/plugininstall"
	"github.com/1lck/Lithe-IDEA/desktop/internal/pluginservice"
	"github.com/1lck/Lithe-IDEA/desktop/internal/plugintrust"
	"github.com/1lck/Lithe-IDEA/desktop/internal/pluginview"
	"github.com/1lck/Lithe-IDEA/desktop/internal/store"
	"github.com/vivaui/viva/app"
)

// This opt-in integration test installs the Agent Hub, Claude Code and Codex archives
// through the real installer into a window over the real Core, and reads the hub as a user does.
// It writes one Claude Code session and one Codex session, each with one model call made a few
// minutes ago, below an empty home, so no session of the user's own is read. The user lets
// Lithe read the sessions of both plugins, the window syncs the session records in the
// background, and the hub's Usage tab then shows what Core summed from them: the calls, the
// token counts, the cache hit rate and the output speed of the Codex call, by day and by model.
// Its Quota tab shows the quota the Codex session reported. The test also writes each CLI's
// user configuration and the project's instruction and MCP files: the Resources tab lists what
// both agent plugins found in them, and the Providers tab each agent's model and the provider
// the Codex configuration defines. Neither CLI runs: the plugins' backends only read the
// session lines Core hands them and the configuration files. At the end every installed package
// is byte for byte as installed.

const (
	agentHubPluginID    = "io.github.lithe-idea.agent-hub"
	agentHubClaudeID    = "io.github.lithe-idea.claude-code"
	agentHubCodexID     = "io.github.lithe-idea.codex"
	agentHubWindowID    = pluginItemPrefix + agentHubPluginID + ".hub"
	agentHubWaitForView = 2 * time.Minute
)

// agentHubArchives are the archives to install, by plugin ID, from the environment; the test
// skips unless all three are named.
func agentHubArchives(t *testing.T) map[string]string {
	t.Helper()
	archives := map[string]string{}
	for id, variable := range map[string]string{
		agentHubPluginID: "LITHE_TEST_AGENT_HUB_ARCHIVE",
		agentHubClaudeID: "LITHE_TEST_CLAUDE_CODE_ARCHIVE",
		agentHubCodexID:  "LITHE_TEST_CODEX_ARCHIVE",
	} {
		archive := os.Getenv(variable)
		if archive == "" {
			t.Skipf("set %s to the plugin's <name>-<version>-darwin.zip", variable)
		}
		archives[id] = archive
	}
	return archives
}

// agentHubSessions is what the written sessions hold that the hub shows.
type agentHubSessions struct {
	// at is when both calls were made.
	at time.Time
	// resetsAt is when the Codex quota window resets.
	resetsAt time.Time
	// home is the test's HOME; the CLIs keep their files in .claude and .codex below it.
	home string
}

// writeAgentHubSessions writes the two sessions of project below a new, otherwise empty HOME
// and points CLAUDE_CONFIG_DIR and CODEX_HOME at the directories the CLIs keep them in by
// default, ~/.claude and ~/.codex, so nothing of the user's own is read and the session record
// cache lives below the test's own cache directory. The login shell is not read.
//
// The Claude Code call reads 500 input tokens, 4,000 cached ones and writes 500 to the cache,
// and answers with 1,400. The Codex call sends 12,000 input tokens, 9,000 of them cached, and
// answers with 600, 120 of them reasoning, in a turn of 4 s whose first token came after
// 1.5 s: 240 tokens a second. Its session last reported 42% of the 5 hour window used.
func writeAgentHubSessions(t *testing.T, project string) agentHubSessions {
	t.Helper()
	home := t.TempDir()
	claudeHome, codexHome := filepath.Join(home, ".claude"), filepath.Join(home, ".codex")
	t.Setenv("HOME", home)
	t.Setenv("CLAUDE_CONFIG_DIR", claudeHome)
	t.Setenv("CODEX_HOME", codexHome)
	t.Setenv(loginenv.SkipVariable, "1")

	at := time.Now().Add(-5 * time.Minute).UTC().Truncate(time.Second)
	sessions := agentHubSessions{at: at, resetsAt: at.Add(3 * time.Hour), home: home}
	stamp := func(offset time.Duration) string { return at.Add(offset).Format("2006-01-02T15:04:05.000Z") }

	const claudeSession = "5f0e6b1c-2d7a-4c8e-9b3f-1a2b3c4d5e6f"
	claude := []map[string]any{
		{"type": "user", "sessionId": claudeSession, "cwd": project, "version": "2.9.0", "timestamp": stamp(-2 * time.Second),
			"message": map[string]any{"role": "user", "content": "Fix the build"}},
		{"type": "assistant", "sessionId": claudeSession, "timestamp": stamp(0), "requestId": "req_1",
			"message": map[string]any{"id": "msg_1", "model": "claude-opus-5-5",
				"content": []any{map[string]any{"type": "text", "text": "Done."}},
				"usage": map[string]any{"input_tokens": 500, "output_tokens": 1400,
					"cache_read_input_tokens": 4000, "cache_creation_input_tokens": 500}}},
	}
	writeAgentHubLines(t, filepath.Join(claudeHome, "projects", "-shop", claudeSession+".jsonl"), claude)

	const codexSession = "019a7c2e-4b1d-7f3a-8c5e-2d6f8a9b0c1d"
	line := func(offset time.Duration, kind string, payload map[string]any) map[string]any {
		return map[string]any{"timestamp": stamp(offset), "type": kind, "payload": payload}
	}
	item := func(offset time.Duration, value map[string]any) map[string]any {
		return line(offset, "event_msg", map[string]any{"type": "item_completed", "thread_id": codexSession, "turn_id": "t1", "item": value})
	}
	codex := []map[string]any{
		line(-4*time.Second, "session_meta", map[string]any{"id": codexSession, "session_id": codexSession, "cwd": project,
			"cli_version": "0.172.0", "model_provider": "openai"}),
		line(-4*time.Second, "turn_context", map[string]any{"turn_id": "t1", "model": "gpt-5.5", "effort": "high", "cwd": project}),
		item(-4*time.Second, map[string]any{"type": "UserMessage", "id": "u1",
			"content": []any{map[string]any{"type": "text", "text": "Fix the tests", "text_elements": []any{}}}}),
		item(0, map[string]any{"type": "AgentMessage", "id": "m1",
			"content": []any{map[string]any{"type": "Text", "text": "Done."}}, "phase": "final_answer"}),
		line(0, "token_usage_record", map[string]any{"response_id": "resp_1", "session_id": codexSession, "thread_id": codexSession,
			"turn_id": "t1", "root_turn_id": "t1", "usage": map[string]any{"input_tokens": 12000, "cached_input_tokens": 9000,
				"cache_write_input_tokens": 0, "output_tokens": 600, "reasoning_output_tokens": 120, "total_tokens": 12600}}),
		line(0, "event_msg", map[string]any{"type": "token_count", "info": nil, "rate_limits": map[string]any{
			"limit_id": "codex", "plan_type": "plus", "secondary": nil,
			"primary": map[string]any{"used_percent": 42.0, "window_minutes": 300, "resets_at": sessions.resetsAt.Unix()}}}),
		line(time.Second, "event_msg", map[string]any{"type": "task_complete", "turn_id": "t1", "root_turn_id": "t1",
			"started_at": at.Add(-4 * time.Second).Unix(), "completed_at": at.Unix(),
			"duration_ms": 4000, "time_to_first_token_ms": 1500, "last_agent_message": "Done."}),
	}
	day := at.Format("2006/01/02")
	name := "rollout-" + at.Format("2006-01-02T15-04-05") + "-" + codexSession + ".jsonl"
	writeAgentHubLines(t, filepath.Join(codexHome, "sessions", filepath.FromSlash(day), name), codex)
	return sessions
}

// writeAgentHubLines writes values as a JSON Lines file at path.
func writeAgentHubLines(t *testing.T, path string, values []map[string]any) {
	t.Helper()
	var text strings.Builder
	for _, value := range values {
		encoded, err := json.Marshal(value)
		if err != nil {
			t.Fatal(err)
		}
		text.Write(encoded)
		text.WriteByte('\n')
	}
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(text.String()), 0o600); err != nil {
		t.Fatal(err)
	}
}

// agentHubConfigs is what writeAgentHubConfigs writes that the Resources and Providers tabs
// show: an MCP server in each CLI's user configuration and the Codex provider it uses.
const (
	agentHubCodexServer   = "docs"
	agentHubClaudeServer  = "browser"
	agentHubProviderName  = "Team gateway"
	agentHubProviderURL   = "https://llm.example.com/v1"
	agentHubProviderKey   = "TEAM_API_KEY"
	agentHubCodexModel    = "gpt-5.5"
	agentHubProjectServer = "issues"
)

// writeAgentHubConfigs writes the configuration the two plugins hand the hub: each CLI's user
// files in its directory below home, and the project's AGENTS.md, CLAUDE.md and .mcp.json.
// Every name and address is made up, and no file holds a key, a token or a password.
func writeAgentHubConfigs(t *testing.T, home, project string) {
	t.Helper()
	files := map[string]string{
		".codex/config.toml": `model = "` + agentHubCodexModel + `"
model_provider = "team"
approval_policy = "on-request"

[model_providers.team]
name = "` + agentHubProviderName + `"
base_url = "` + agentHubProviderURL + `"
env_key = "` + agentHubProviderKey + `"

[profiles.fast]
model = "gpt-5.5-mini"
model_provider = "openai"

[mcp_servers.` + agentHubCodexServer + `]
url = "https://mcp.example.com/docs"

[mcp_servers.db]
command = "db-mcp"
enabled = false

[shell_environment_policy.set]
GOFLAGS = "-mod=mod"
`,
		".codex/AGENTS.md":                     "Answer briefly.\n",
		".codex/prompts/review.md":             "---\ndescription: Review the staged changes\n---\nReview the diff.\n",
		".codex/skills/release-notes/SKILL.md": "---\nname: release-notes\ndescription: Drafts release notes from merged changes\n---\n",
		".codex/agents/reviewer.toml":          "name = \"reviewer\"\ndescription = \"Reviews diffs\"\ndeveloper_instructions = \"Review the diff.\"\n",
		".codex/rules/default.rules":           "prefix_rule(pattern = [\"go\", \"test\"], decision = \"allow\")\n",
		".codex/hooks.json": `{ "hooks": { "PreToolUse": [{ "matcher": "shell",
  "hooks": [{ "type": "command", "command": "guard" }] }] } }
`,
		".claude/CLAUDE.md": "Answer briefly.\n",
		".claude/settings.json": `{ "model": "opus", "env": { "MAX_THINKING_TOKENS": "8000" },
  "permissions": { "allow": ["Bash(go test:*)"], "deny": ["Read(./.env)"] },
  "hooks": { "PostToolUse": [{ "matcher": "Edit|Write", "hooks": [{ "type": "command", "command": "gofmt -w" }] }] } }
`,
		// With CLAUDE_CONFIG_DIR set, Claude Code keeps its global state in that directory.
		".claude/.claude.json":          `{ "mcpServers": { "` + agentHubClaudeServer + `": { "type": "stdio", "command": "browser-mcp" } } }` + "\n",
		".claude/agents/reviewer.md":    "---\nname: reviewer\ndescription: Reviews diffs\n---\nReview the diff.\n",
		".claude/commands/fix-issue.md": "---\ndescription: Fix a GitHub issue\n---\nFix the issue.\n",
		".claude/skills/pdf/SKILL.md":   "---\nname: pdf\ndescription: Reads PDFs\n---\n",
	}
	for name, text := range files {
		writeAgentHubFile(t, filepath.Join(home, filepath.FromSlash(name)), text)
	}
	for name, text := range map[string]string{
		"AGENTS.md": "Run go test before committing.\n",
		"CLAUDE.md": "Run go test before committing.\n",
		".mcp.json": `{ "mcpServers": { "` + agentHubProjectServer + `": { "type": "http", "url": "https://mcp.example.com/issues" } } }` + "\n",
	} {
		writeAgentHubFile(t, filepath.Join(project, name), text)
	}
}

func writeAgentHubFile(t *testing.T, path, text string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(text), 0o600); err != nil {
		t.Fatal(err)
	}
}

// installAgentHubArchives installs and enables every archive in one isolated plugin root and
// returns the installed package directories by plugin ID.
func installAgentHubArchives(t *testing.T, h *harness, archives map[string]string) map[string]string {
	t.Helper()
	// The window's own plugin service, which the window attached to its host services the way a
	// started Lithe does, so the hub's lithe/host/views/refresh reaches the open view.
	service := h.app.plugins
	if service == nil {
		t.Fatal("the window opened without its plugin service")
	}
	t.Cleanup(service.Host.StopAll)
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	installed := map[string]string{}
	for id, archive := range archives {
		plan, err := service.Installer.Prepare(ctx, plugininstall.Request{ArchivePath: archive, Root: service.Root, Source: plugintrust.Disk})
		if err != nil {
			t.Fatalf("prepare %s: %v", archive, err)
		}
		if plan.ID != id {
			_ = service.Installer.Discard(plan)
			t.Fatalf("%s holds %s, want %s", archive, plan.ID, id)
		}
		done, err := service.Installer.Commit(plan)
		if err != nil {
			_ = service.Installer.Discard(plan)
			t.Fatalf("install %s: %v", id, err)
		}
		if err := service.Manager.SetEnabled(id, true); err != nil {
			t.Fatal(err)
		}
		installed[id] = done.Path
	}
	return installed
}

// agentHubDigest hashes every file of an installed package, so the test can prove the
// workflow left it byte for byte as installed.
func agentHubDigest(t *testing.T, root string) map[string]string {
	t.Helper()
	digest := map[string]string{}
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		file, err := os.Open(path)
		if err != nil {
			return err
		}
		sum := sha256.New()
		_, readErr := io.Copy(sum, file)
		if closeErr := file.Close(); readErr == nil {
			readErr = closeErr
		}
		if readErr != nil {
			return readErr
		}
		relative, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		digest[relative] = hex.EncodeToString(sum.Sum(nil))
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	return digest
}

// agentHubWords are the hub's words the test reads and clicks, in one interface language.
type agentHubWords struct {
	byModel, quota                                              string
	calls, input, output, cacheRead, cacheWrite, reasoning, hit string
	cost, plan, fiveHours, used, resets, updated, codex         string
	resources, providers, currentModel, modelFrom, provider     string
	inUse, user, project                                        string
	// mcpServers and instructions are two of the Resources tab's categories.
	mcpServers, instructions string
}

var agentHubEnglish = agentHubWords{
	byModel: "By model", quota: "Quota",
	calls: "Calls", input: "Input", output: "Output", cacheRead: "Cache read", cacheWrite: "Cache write",
	reasoning: "Reasoning", hit: "Cache hit rate", cost: "At API prices",
	plan: "Plan", fiveHours: "5 h", used: "Used", resets: "Resets", updated: "Updated", codex: "Codex",
	resources: "Resources", providers: "Providers", currentModel: "Current model", modelFrom: "Model from",
	provider: "Current provider", inUse: "In use", user: "User", project: "Project",
	mcpServers: "MCP servers", instructions: "Instructions",
}

var agentHubChinese = agentHubWords{
	byModel: "按模型", quota: "额度",
	calls: "调用", input: "输入", output: "输出", cacheRead: "缓存读取", cacheWrite: "缓存写入",
	reasoning: "推理", hit: "缓存命中率", cost: "按 API 价格估算",
	plan: "套餐", fiveHours: "5 小时", used: "已用", resets: "重置", updated: "更新于", codex: "Codex",
	resources: "资源库", providers: "供应商", currentModel: "当前模型", modelFrom: "模型来源",
	provider: "当前供应商", inUse: "使用中", user: "用户", project: "项目",
	mcpServers: "MCP 服务器", instructions: "指令",
}

// agentHubHarness is a window in language over the real Core, with the three plugins installed
// and enabled, the project open and the two sessions written; open makes its driver.
type agentHubHarness struct {
	*harness
	sessions  agentHubSessions
	installed map[string]string
	before    map[string]map[string]string
}

func newAgentHubHarness(t *testing.T, theme, language string, open func(app.Config) (*app.Driver, func(), error)) *agentHubHarness {
	t.Helper()
	archives := agentHubArchives(t)
	project := filepath.Join(t.TempDir(), "shop")
	if err := os.MkdirAll(filepath.Join(project, "src"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(project, "src", "main.go"), []byte("package main\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	sessions := writeAgentHubSessions(t, project)
	writeAgentHubConfigs(t, sessions.home, project)
	prefs := store.At(t.TempDir())
	if err := prefs.Save(settingsFile, settings{Theme: themeChoice(theme), Language: language, DisableAutoSave: true}); err != nil {
		t.Fatal(err)
	}
	kernel := &testKernel{Client: core.NewClient()}
	if open == nil {
		open = func(config app.Config) (*app.Driver, func(), error) {
			config.Width, config.Height = 1440, 900
			driver, err := app.NewDriver(config, nil)
			if err != nil {
				return nil, nil, err
			}
			return driver, driver.Close, nil
		}
	}
	h := newHarnessWithDriver(t, Options{
		Kernel: kernel, PluginKernel: kernel, PluginRoot: t.TempDir(), Store: prefs, Languages: []string{language},
		AgentKernel: agents.NewClient(kernel.Client),
	}, open)
	installed := installAgentHubArchives(t, h, archives)
	before := map[string]map[string]string{}
	for id, path := range installed {
		before[id] = agentHubDigest(t, path)
	}
	hub := &agentHubHarness{harness: h, sessions: sessions, installed: installed, before: before}

	// The reload registers the hub's tool window and hands Core the agents of the two plugins.
	h.app.reloadPluginLanguages()
	awaitStateWithin(t, h, time.Minute, "the agents of both plugins configured", func() bool {
		return h.app.agentsView.configured && len(h.app.agentsView.catalog) == 2 && hub.window() != nil
	})
	h.openTree(t, project)
	return hub
}

// window is the hub's tool window in the catalog, nil before the reload registered it.
func (h *agentHubHarness) window() *pluginservice.ToolWindow {
	for index := range h.app.chrome.catalog {
		if it := &h.app.chrome.catalog[index]; it.id == agentHubWindowID && it.tool != nil {
			return it.tool
		}
	}
	return nil
}

// allowSessions lets Lithe read the sessions of both agent plugins, as the Agent settings page
// does, and waits for the window's background sync of their records to end.
func (h *agentHubHarness) allowSessions(t *testing.T) {
	t.Helper()
	h.app.setAgentSessionConsent(agentHubClaudeID, true)
	h.app.setAgentSessionConsent(agentHubCodexID, true)
	awaitStateWithin(t, h.harness, agentHubWaitForView, "the session records of both agents synced", func() bool {
		s := h.app.agentsView.recordSync
		return len(h.app.agentsView.readableAgents()) == 2 && !s.last.IsZero() && !s.running && !s.again
	})
	h.settle()
}

// openHub opens the hub's tool window and reports its view's state when the test fails.
func (h *agentHubHarness) openHub(t *testing.T) {
	t.Helper()
	// The hub is a bottom tool window; as tall as the window allows, it shows the tables whole.
	h.app.layout.bottom = 10000
	h.app.reduceChrome(core.SetChromeOpen(agentHubWindowID, true))
	h.settle()
	t.Cleanup(func() {
		if !t.Failed() {
			return
		}
		if v := h.view(); v != nil {
			drawn, _ := json.MarshalIndent(v.session.View(), "", "  ")
			t.Logf("the hub's view, error %v:\n%s", v.session.Err(), drawn)
		}
	})
}

// view is the hub's view in the open project, nil before it first shows.
func (h *agentHubHarness) view() *pluginViewState {
	window, p := h.window(), h.app.project
	if window == nil || p == nil {
		return nil
	}
	return p.pluginViews[pluginViewKey(window)]
}

// awaitNodes waits until the hub's view draws nodes that satisfy ready and returns them.
func (h *agentHubHarness) awaitNodes(t *testing.T, what string, ready func([]pluginview.Node) bool) []pluginview.Node {
	t.Helper()
	var nodes []pluginview.Node
	awaitStateWithin(t, h.harness, agentHubWaitForView, what, func() bool {
		v := h.view()
		if v == nil || !v.session.Drawn() {
			return false
		}
		nodes = v.session.View()
		return ready(nodes)
	})
	h.settle()
	return nodes
}

// clickText clicks the drawn text value, a segmented control's option, and lets the view
// answer.
func (h *agentHubHarness) clickText(value string) {
	h.t.Helper()
	h.click(center(h.shownText(value)))
	h.settle()
}

// agentHubNode is the node with id among nodes and their children, nil when there is none.
func agentHubNode(nodes []pluginview.Node, match func(*pluginview.Node) bool) *pluginview.Node {
	for index := range nodes {
		if match(&nodes[index]) {
			return &nodes[index]
		}
		if found := agentHubNode(nodes[index].Children, match); found != nil {
			return found
		}
	}
	return nil
}

func agentHubID(id string) func(*pluginview.Node) bool {
	return func(node *pluginview.Node) bool { return node.ID == id }
}

func agentHubSection(title string) func(*pluginview.Node) bool {
	return func(node *pluginview.Node) bool { return node.Type == "section" && node.Title == title }
}

// agentHubPairs are the pairs of the first keyValue below node, by label, in order.
func agentHubPairs(node *pluginview.Node) ([]string, map[string]string) {
	list := agentHubNode(node.Children, func(child *pluginview.Node) bool { return child.Type == "keyValue" })
	if list == nil {
		return nil, nil
	}
	var labels []string
	pairs := map[string]string{}
	for _, item := range list.Items {
		labels = append(labels, item.Label)
		pairs[item.Label] = item.Value
	}
	return labels, pairs
}

// agentHubRows are a table's rows by their first cell.
func agentHubRows(table *pluginview.Node) map[string][]string {
	rows := map[string][]string{}
	for _, row := range table.Rows {
		if len(row) > 0 {
			rows[row[0]] = row[1:]
		}
	}
	return rows
}

func agentHubSame(t *testing.T, what string, got, want []string) {
	t.Helper()
	if strings.Join(got, " | ") != strings.Join(want, " | ") {
		t.Fatalf("%s: %q, want %q", what, got, want)
	}
}

// readUsage checks the Usage tab by day, as the hub opens, and then by model.
func (h *agentHubHarness) readUsage(t *testing.T, words agentHubWords, shot func(string)) {
	t.Helper()
	nodes := h.awaitNodes(t, "the hub's usage by day", func(nodes []pluginview.Node) bool {
		return agentHubNode(nodes, agentHubID("totals")) != nil && agentHubNode(nodes, agentHubID("speedTable")) != nil
	})
	labels, totals := agentHubPairs(agentHubNode(nodes, agentHubID("totals")))
	agentHubSame(t, "the totals' labels", labels,
		[]string{words.calls, words.input, words.output, words.cacheRead, words.cacheWrite, words.reasoning, words.hit, words.cost})
	// Codex counts its cached tokens in its input: 12,000 sent are 3,000 input and 9,000 read.
	for label, want := range map[string]string{
		words.calls: "2", words.input: "3.5K", words.output: "2.0K", words.cacheRead: "13.0K", words.cacheWrite: "500",
		words.reasoning: "120",
		// 13,000 read of the 17,000 sent: 3,500 input, 13,000 read and 500 written.
		words.hit: "76.5%",
		// The window hands Core no price table, so no cost is computed.
		words.cost: "—",
	} {
		if totals[label] != want {
			t.Fatalf("the totals show %s %q, want %q (all %v)", label, totals[label], want, totals)
		}
	}
	day := h.sessions.at.Local().Format("2006-01-02")
	days := agentHubRows(agentHubNode(nodes, agentHubID("summaries")))
	if len(days) != 1 {
		t.Fatalf("the usage by day has rows %v, want one for %s", days, day)
	}
	agentHubSame(t, "the day's row", days[day], []string{"2", "0", "3.5K", "2.0K", "13.0K", "500", "76.5%", "—"})
	// Only the Codex call carries its timing: 600 tokens in the 2.5 s after the first.
	speeds := agentHubNode(nodes, agentHubID("speedTable"))
	if len(speeds.Rows) != 1 {
		t.Fatalf("the speeds have rows %v, want gpt-5.5 only", speeds.Rows)
	}
	agentHubSame(t, "the speed row", speeds.Rows[0], []string{"gpt-5.5", "240.0", "1"})
	for _, drawn := range []string{"3.5K", "13.0K", "76.5%", day} {
		if !h.shows(drawn) {
			t.Fatalf("the Usage tab does not draw %q", drawn)
		}
	}
	if shot != nil {
		shot("usage-by-day")
	}

	h.clickText(words.byModel)
	nodes = h.awaitNodes(t, "the hub's usage by model", func(nodes []pluginview.Node) bool {
		table := agentHubNode(nodes, agentHubID("summaries"))
		return table != nil && agentHubRows(table)["gpt-5.5"] != nil
	})
	models := agentHubRows(agentHubNode(nodes, agentHubID("summaries")))
	if len(models) != 2 {
		t.Fatalf("the usage by model has rows %v, want gpt-5.5 and claude-opus-5-5", models)
	}
	agentHubSame(t, "the gpt-5.5 row", models["gpt-5.5"], []string{"1", "0", "3.0K", "600", "9.0K", "0", "75.0%", "—"})
	agentHubSame(t, "the claude-opus-5-5 row", models["claude-opus-5-5"], []string{"1", "0", "500", "1.4K", "4.0K", "500", "80.0%", "—"})
	for _, drawn := range []string{"gpt-5.5", "claude-opus-5-5", "75.0%", "80.0%"} {
		if !h.shows(drawn) {
			t.Fatalf("the usage by model does not draw %q", drawn)
		}
	}
	if shot != nil {
		shot("usage-by-model")
	}
}

// readQuota checks the Quota tab: the Codex quota its session reported, under the agent's name.
func (h *agentHubHarness) readQuota(t *testing.T, words agentHubWords, shot func(string)) {
	t.Helper()
	h.clickText(words.quota)
	nodes := h.awaitNodes(t, "the hub's Codex quota", func(nodes []pluginview.Node) bool {
		return agentHubNode(nodes, agentHubSection(words.codex)) != nil
	})
	if agentHubNode(nodes, agentHubSection("Claude Code")) != nil {
		t.Fatal("the Quota tab shows Claude Code, whose sessions report no quota")
	}
	section := agentHubNode(nodes, agentHubSection(words.codex))
	labels, pairs := agentHubPairs(section)
	agentHubSame(t, "the Codex quota's labels", labels, []string{words.plan, words.fiveHours})
	resets := time.UnixMilli(h.sessions.resetsAt.UnixMilli()).Local().Format("01-02 15:04")
	if want := words.used + " 42% · " + words.resets + " " + resets; pairs[words.fiveHours] != want || pairs[words.plan] != "plus" {
		t.Fatalf("the Codex quota shows %v, want plan plus and %s %q", pairs, words.fiveHours, want)
	}
	updated := words.updated + " " + h.sessions.at.Local().Format("01-02 15:04")
	if agentHubNode(section.Children, func(node *pluginview.Node) bool { return node.Text == updated }) == nil {
		t.Fatalf("the Codex quota does not say %q", updated)
	}
	for _, drawn := range []string{words.used + " 42%", "plus", words.fiveHours} {
		if !h.shows(drawn) {
			t.Fatalf("the Quota tab does not draw %q", drawn)
		}
	}
	if shot != nil {
		shot("quota")
	}
}

// agentHubCategory is the Resources tab's category whose label starts with word, nil when the
// tree does not list it.
func agentHubCategory(nodes []pluginview.Node, word string) *pluginview.Item {
	tree := agentHubNode(nodes, agentHubID("resources"))
	if tree == nil {
		return nil
	}
	for index := range tree.Items {
		if strings.HasPrefix(tree.Items[index].Label, word+" (") {
			return &tree.Items[index]
		}
	}
	return nil
}

// agentHubLists reports whether category lists a resource called name whose detail holds
// every one of parts.
func agentHubLists(category *pluginview.Item, name string, parts ...string) bool {
	if category == nil {
		return false
	}
	for _, child := range category.Children {
		if child.Label != name {
			continue
		}
		found := true
		for _, part := range parts {
			found = found && strings.Contains(child.Detail, part)
		}
		if found {
			return true
		}
	}
	return false
}

// readResources checks the Resources tab: what both agent plugins found in their user
// directories and in the project, under one category each, every file in the home directory
// shown below ~. It then opens every category, as the screenshot shows them.
func (h *agentHubHarness) readResources(t *testing.T, words agentHubWords, shot func(string)) {
	t.Helper()
	h.clickText(words.resources)
	nodes := h.awaitNodes(t, "the hub's resources of both agents", func(nodes []pluginview.Node) bool {
		servers := agentHubCategory(nodes, words.mcpServers)
		return agentHubLists(servers, agentHubCodexServer, words.codex) &&
			agentHubLists(servers, agentHubClaudeServer, "Claude Code") &&
			agentHubLists(servers, agentHubProjectServer, "Claude Code")
	})
	instructions := agentHubCategory(nodes, words.instructions)
	for _, want := range [][]string{
		{"AGENTS.md", words.codex, words.user, "~/.codex/AGENTS.md"},
		{"AGENTS.md", words.codex, words.project + " · AGENTS.md"},
		{"CLAUDE.md", "Claude Code", words.user, "~/.claude/CLAUDE.md"},
		{"CLAUDE.md", "Claude Code", words.project + " · CLAUDE.md"},
	} {
		if !agentHubLists(instructions, want[0], want[1:]...) {
			t.Fatalf("the instructions do not list %q, they list %+v", want, instructions.Children)
		}
	}
	tree := agentHubNode(nodes, agentHubID("resources"))
	labels := make([]string, 0, len(tree.Items))
	for _, item := range tree.Items {
		labels = append(labels, item.Label)
		for _, child := range item.Children {
			if strings.Contains(child.Label+child.Detail, h.sessions.home) {
				t.Fatalf("%s shows the home directory: %q %q", item.Label, child.Label, child.Detail)
			}
		}
	}
	// A double click opens a category. From the last up, so the ones above stay in place.
	for index := len(labels) - 1; index >= 0; index-- {
		at := center(h.shownText(labels[index]))
		if err := h.driver.DoubleClick(at.X, at.Y); err != nil {
			t.Fatal(err)
		}
		h.settle()
	}
	for _, drawn := range []string{"~/.codex/AGENTS.md", agentHubCodexServer, agentHubClaudeServer, agentHubProjectServer} {
		if !h.shows(drawn) {
			t.Fatalf("the Resources tab does not draw %q", drawn)
		}
	}
	if shot != nil {
		shot("resources")
	}
}

// readProviders checks the Providers tab: each agent's model and provider, and the provider
// the Codex configuration defines with its address and the name of its key variable.
func (h *agentHubHarness) readProviders(t *testing.T, words agentHubWords, shot func(string)) {
	t.Helper()
	h.clickText(words.providers)
	nodes := h.awaitNodes(t, "the hub's providers of both agents", func(nodes []pluginview.Node) bool {
		return agentHubNode(nodes, agentHubSection(words.codex)) != nil && agentHubNode(nodes, agentHubSection("Claude Code")) != nil
	})
	codex := agentHubNode(nodes, agentHubSection(words.codex))
	_, pairs := agentHubPairs(codex)
	if pairs[words.currentModel] != agentHubCodexModel || pairs[words.modelFrom] != "~/.codex/config.toml" ||
		pairs[words.provider] != agentHubProviderName {
		t.Fatalf("the Codex providers show %v, want model %s from ~/.codex/config.toml and provider %s",
			pairs, agentHubCodexModel, agentHubProviderName)
	}
	table := agentHubNode(codex.Children, func(node *pluginview.Node) bool { return node.Type == "table" })
	if table == nil {
		t.Fatal("the Codex providers have no table")
	}
	agentHubSame(t, "the Codex provider row", agentHubRows(table)[agentHubProviderName],
		[]string{agentHubProviderURL, agentHubProviderKey, "~/.codex/config.toml", words.inUse})
	_, pairs = agentHubPairs(agentHubNode(nodes, agentHubSection("Claude Code")))
	if pairs[words.currentModel] != "opus" || pairs[words.modelFrom] != "~/.claude/settings.json" {
		t.Fatalf("the Claude Code providers show %v, want model opus from ~/.claude/settings.json", pairs)
	}
	for _, drawn := range []string{agentHubProviderURL, agentHubProviderKey, agentHubProviderName} {
		if !h.shows(drawn) {
			t.Fatalf("the Providers tab does not draw %q", drawn)
		}
	}
	if shot != nil {
		shot("providers")
	}
}

// finish stops the plugins' backends and checks every package is as installed.
func (h *agentHubHarness) finish(t *testing.T) {
	t.Helper()
	if h.app.plugins.Host.Running(agentHubPluginID) == nil {
		t.Fatal("the hub's backend is not running after drawing its view")
	}
	h.app.plugins.Host.StopAll()
	for id, path := range h.installed {
		after := agentHubDigest(t, path)
		if len(after) != len(h.before[id]) {
			t.Fatalf("%s now has %d files, it had %d", id, len(after), len(h.before[id]))
		}
		for name, sum := range h.before[id] {
			if after[name] != sum {
				t.Fatalf("the workflow changed %s of %s", name, id)
			}
		}
	}
}

func TestAgentHubShowsUsageQuotaResourcesAndProvidersOfTheAgents(t *testing.T) {
	h := newAgentHubHarness(t, "dark", "en", nil)
	h.allowSessions(t)
	h.openHub(t)
	h.readUsage(t, agentHubEnglish, nil)
	h.readQuota(t, agentHubEnglish, nil)
	h.readResources(t, agentHubEnglish, nil)
	h.readProviders(t, agentHubEnglish, nil)
	h.finish(t)
}
