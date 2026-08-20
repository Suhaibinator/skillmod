package engine

import (
	"testing"

	"github.com/suhaibinator/skillmod/internal/modfile"
)

func TestMergeUserDefaultsRepoWins(t *testing.T) {
	user := &modfile.File{Overlay: true,
		Requires: []modfile.Require{{Path: "example.com/shared", Version: "v1.0.0"}, {Path: "example.com/user", Version: "v1.0.0"}},
		Uses:     []modfile.Use{{Target: "example.com/user/tool"}, {Target: "example.com/shared/user-choice"}},
		Disables: []modfile.Disable{{Target: "example.com/shared/user-choice"}},
	}
	repo := &modfile.File{Module: "example.com/root", Skillmod: "1",
		Requires: []modfile.Require{{Path: "example.com/shared", Version: "v1.2.0"}},
		Uses:     []modfile.Use{{Target: "example.com/shared/review"}},
	}
	merged := MergeUserDefaults(repo, user)
	if len(merged.Requires) != 2 || merged.Requires[0].Version != "v1.2.0" {
		t.Fatalf("unexpected requirements: %#v", merged.Requires)
	}
	if len(merged.Uses) != 2 {
		t.Fatalf("unexpected uses: %#v", merged.Uses)
	}
}
