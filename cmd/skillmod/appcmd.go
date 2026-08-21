package main

import (
	"github.com/suhaibinator/skillmod/internal/app"
	"github.com/suhaibinator/skillmod/internal/config"
)

func currentAppManager() (*app.Manager, error) {
	root, err := findModuleRoot("")
	if err != nil {
		return nil, err
	}
	paths, err := config.UserPaths()
	if err != nil {
		return nil, err
	}
	return app.NewManager(root, paths)
}
