package main

import "testing"

func TestBrowserCommand(t *testing.T) {
	const rawURL = "http://127.0.0.1:7545/"
	tests := []struct {
		goos string
		name string
		args []string
	}{
		{goos: "darwin", name: "open", args: []string{rawURL}},
		{goos: "windows", name: "rundll32", args: []string{"url.dll,FileProtocolHandler", rawURL}},
		{goos: "linux", name: "xdg-open", args: []string{rawURL}},
	}
	for _, test := range tests {
		name, args, err := browserCommand(test.goos, rawURL)
		if err != nil {
			t.Fatalf("%s: %v", test.goos, err)
		}
		if name != test.name || len(args) != len(test.args) {
			t.Fatalf("%s: got %q %q, want %q %q", test.goos, name, args, test.name, test.args)
		}
		for index := range args {
			if args[index] != test.args[index] {
				t.Fatalf("%s: argument %d = %q, want %q", test.goos, index, args[index], test.args[index])
			}
		}
	}
	if _, _, err := browserCommand("plan9", rawURL); err == nil {
		t.Fatal("unsupported platform was accepted")
	}
}
