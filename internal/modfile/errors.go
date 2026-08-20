package modfile

import (
	"fmt"
	"strings"
)

// Diagnostic is one actionable manifest error.
type Diagnostic struct {
	Pos     Position
	Message string
}

func (d Diagnostic) Error() string {
	if at := d.Pos.String(); at != "" {
		return at + ": " + d.Message
	}
	return d.Message
}

// Diagnostics groups all errors found in one parse or validation pass.
type Diagnostics []Diagnostic

func (d Diagnostics) Error() string {
	if len(d) == 0 {
		return ""
	}
	var b strings.Builder
	for i := range d {
		if i > 0 {
			b.WriteByte('\n')
		}
		b.WriteString(d[i].Error())
	}
	return b.String()
}

// Add appends an error at pos.
func (d *Diagnostics) Add(pos Position, format string, args ...any) {
	*d = append(*d, Diagnostic{Pos: pos, Message: fmt.Sprintf(format, args...)})
}

func (d Diagnostics) err() error {
	if len(d) == 0 {
		return nil
	}
	return d
}
