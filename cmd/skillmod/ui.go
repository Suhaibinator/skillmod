package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"log"
	"net"
	"net/http"
	"os/signal"
	"time"

	"github.com/suhaibinator/skillmod/internal/app"
	"github.com/suhaibinator/skillmod/internal/config"
	"github.com/suhaibinator/skillmod/internal/webui"
	webuiassets "github.com/suhaibinator/skillmod/web"
)

const defaultUIPort = 7545

var uiListen = net.Listen

func (c *command) ui(ctx context.Context, args []string) error {
	flags := flag.NewFlagSet("ui", flag.ContinueOnError)
	flags.SetOutput(c.stderr)
	port := flags.Int("port", defaultUIPort, "loopback port")
	noOpen := flags.Bool("no-open", false, "do not open a browser")
	if err := parseFlags(flags, args); err != nil {
		return err
	}
	if flags.NArg() != 0 || *port < 1 || *port > 65535 {
		return errors.New("usage: skillmod ui [--port 7545] [--no-open]")
	}
	root, err := findModuleRoot("")
	if err != nil {
		return err
	}
	paths, err := config.UserPaths()
	if err != nil {
		return err
	}
	manager, err := app.NewManager(root, paths)
	if err != nil {
		return err
	}
	host := fmt.Sprintf("127.0.0.1:%d", *port)
	listener, err := uiListen("tcp4", host)
	if err != nil {
		return fmt.Errorf("listen on %s: %w; choose another port with --port", host, err)
	}
	defer listener.Close()
	server, err := webui.New(webui.Options{
		Backend: uiBackend{manager: manager}, Assets: webuiassets.Static(),
		ExpectedHost: host,
	})
	if err != nil {
		return err
	}
	defer server.Close()

	url := "http://" + host + "/"
	fmt.Fprintf(c.stdout, "skillmod UI: %s\n", url)
	if !*noOpen {
		if err := openBrowser(ctx, url); err != nil {
			fmt.Fprintf(c.stderr, "warning: %v; open %s manually\n", err, url)
		}
	}

	httpServer := &http.Server{
		Handler:           server,
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       15 * time.Second,
		WriteTimeout:      30 * time.Second,
		IdleTimeout:       60 * time.Second,
		MaxHeaderBytes:    32 << 10,
		ErrorLog:          log.New(c.stderr, "skillmod ui: ", 0),
	}
	serveErrors := make(chan error, 1)
	go func() { serveErrors <- httpServer.Serve(listener) }()

	serverContext, stop := signal.NotifyContext(ctx, uiShutdownSignals...)
	defer stop()
	select {
	case serveErr := <-serveErrors:
		if errors.Is(serveErr, http.ErrServerClosed) {
			return nil
		}
		return serveErr
	case <-serverContext.Done():
		shutdownContext, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if err := httpServer.Shutdown(shutdownContext); err != nil {
			return fmt.Errorf("shut down UI server: %w", err)
		}
		serveErr := <-serveErrors
		if serveErr != nil && !errors.Is(serveErr, http.ErrServerClosed) {
			return serveErr
		}
		return nil
	}
}
