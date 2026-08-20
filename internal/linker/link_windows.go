//go:build windows

package linker

import (
	"encoding/binary"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"unicode/utf16"

	"golang.org/x/sys/windows"
)

var reOpenFileProcedure = windows.NewLazySystemDLL("kernel32.dll").NewProc("ReOpenFile")

func createDirectoryLink(root *os.Root, rootPath, linkPath, target string) error {
	_ = rootPath
	if err := root.Mkdir(linkPath, 0o755); err != nil {
		return err
	}
	// Open through os.Root first so every path component is resolved beneath
	// the repository without following a reparse point. ReOpenFile then grants
	// the write access required by FSCTL_SET_REPARSE_POINT to this exact object,
	// without performing another pathname lookup.
	file, err := root.OpenFile(linkPath+string(filepath.Separator), os.O_RDONLY, 0)
	if err != nil {
		return fmt.Errorf("open junction staging directory: %w", err)
	}
	defer file.Close()
	writeHandle, err := reopenDirectoryForReparse(windows.Handle(file.Fd()))
	if err != nil {
		return fmt.Errorf("reopen junction staging directory: %w", err)
	}
	defer windows.CloseHandle(writeHandle)
	buffer, err := junctionReparseBuffer(target)
	if err == nil {
		var returned uint32
		err = windows.DeviceIoControl(
			writeHandle, windows.FSCTL_SET_REPARSE_POINT,
			&buffer[0], uint32(len(buffer)), nil, 0, &returned, nil,
		)
	}
	if err != nil {
		return fmt.Errorf("create directory junction: %w", err)
	}
	return nil
}

func reopenDirectoryForReparse(original windows.Handle) (windows.Handle, error) {
	handle, _, callErr := reOpenFileProcedure.Call(
		uintptr(original),
		uintptr(windows.GENERIC_WRITE),
		uintptr(windows.FILE_SHARE_READ|windows.FILE_SHARE_WRITE|windows.FILE_SHARE_DELETE),
		uintptr(windows.FILE_FLAG_OPEN_REPARSE_POINT|windows.FILE_FLAG_BACKUP_SEMANTICS),
	)
	if windows.Handle(handle) == windows.InvalidHandle {
		if callErr != nil && callErr != syscall.Errno(0) {
			return windows.InvalidHandle, callErr
		}
		return windows.InvalidHandle, syscall.EINVAL
	}
	return windows.Handle(handle), nil
}

func removeDirectoryLink(root *os.Root, linkPath string) error { return root.Remove(linkPath) }

func junctionReparseBuffer(target string) ([]byte, error) {
	absolute, err := filepath.Abs(target)
	if err != nil {
		return nil, err
	}
	absolute = filepath.Clean(absolute)
	printName := strings.TrimPrefix(absolute, `\\?\`)
	if strings.HasPrefix(absolute, `\\?\UNC\`) {
		printName = `\\` + strings.TrimPrefix(absolute, `\\?\UNC\`)
	}
	substitute := `\??\` + printName
	if strings.HasPrefix(printName, `\\`) {
		substitute = `\??\UNC\` + strings.TrimPrefix(printName, `\\`)
	}
	substituteUTF16 := utf16.Encode([]rune(substitute))
	printUTF16 := utf16.Encode([]rune(printName))
	pathBytes := 2 * (len(substituteUTF16) + 1 + len(printUTF16) + 1)
	dataLength := 8 + pathBytes
	if dataLength > 0xffff || 8+dataLength > windows.MAXIMUM_REPARSE_DATA_BUFFER_SIZE {
		return nil, errors.New("junction target path is too long")
	}
	buffer := make([]byte, 8+dataLength)
	binary.LittleEndian.PutUint32(buffer[0:4], windows.IO_REPARSE_TAG_MOUNT_POINT)
	binary.LittleEndian.PutUint16(buffer[4:6], uint16(dataLength))
	binary.LittleEndian.PutUint16(buffer[8:10], 0) // substitute offset
	binary.LittleEndian.PutUint16(buffer[10:12], uint16(2*len(substituteUTF16)))
	printOffset := 2 * (len(substituteUTF16) + 1)
	binary.LittleEndian.PutUint16(buffer[12:14], uint16(printOffset))
	binary.LittleEndian.PutUint16(buffer[14:16], uint16(2*len(printUTF16)))
	offset := 16
	for _, value := range substituteUTF16 {
		binary.LittleEndian.PutUint16(buffer[offset:offset+2], value)
		offset += 2
	}
	offset += 2 // substitute NUL
	for _, value := range printUTF16 {
		binary.LittleEndian.PutUint16(buffer[offset:offset+2], value)
		offset += 2
	}
	return buffer, nil
}
