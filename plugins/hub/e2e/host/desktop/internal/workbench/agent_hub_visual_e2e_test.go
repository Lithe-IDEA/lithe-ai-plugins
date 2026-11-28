//go:build vivahead && lithevisual

package workbench

import (
	"os"
	"path/filepath"
	"testing"

	"github.com/vivaui/viva/app"
	"github.com/vivaui/viva/headless"
)

// TestVisualAgentHub captures the hub over the sessions and configuration
// TestAgentHubShowsUsageQuotaResourcesAndProvidersOfTheAgents writes, with the same checks: the
// Usage tab by day and by model, the Quota tab, the Resources tab with every category open and
// the Providers tab, in the dark theme in English and the light theme in Chinese. The images go
// to LITHE_VISUAL_OUTPUT_DIR.
func TestVisualAgentHub(t *testing.T) {
	out := os.Getenv("LITHE_VISUAL_OUTPUT_DIR")
	if out == "" {
		t.Skip("set LITHE_VISUAL_OUTPUT_DIR")
	}
	if err := os.MkdirAll(out, 0o755); err != nil {
		t.Fatal(err)
	}
	for _, look := range []struct {
		theme, language string
		words           agentHubWords
	}{
		{"dark", "en", agentHubEnglish},
		{"light", "zh-Hans", agentHubChinese},
	} {
		t.Run(look.theme+"-"+look.language, func(t *testing.T) {
			var session *headless.Session
			h := newAgentHubHarness(t, look.theme, look.language, func(config app.Config) (*app.Driver, func(), error) {
				config.Width, config.Height = 1440, 900
				var err error
				session, err = headless.Open(config, nil, headless.Options{})
				if err != nil {
					return nil, nil, err
				}
				return session.Driver(), session.Close, nil
			})
			// Each scene asks for a frame first, so the image shows the state the checks just read.
			shot := func(scene string) {
				t.Helper()
				h.redraw()
				h.settleChain()
				if err := session.Screenshot(filepath.Join(out, "agent-hub-"+scene+"-"+look.theme+"-"+look.language+".png")); err != nil {
					t.Fatal(err)
				}
			}
			h.allowSessions(t)
			h.openHub(t)
			h.readUsage(t, look.words, shot)
			h.readQuota(t, look.words, shot)
			h.readResources(t, look.words, shot)
			h.readProviders(t, look.words, shot)
			h.finish(t)
		})
	}
}
