package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"strings"
	"time"
)

const telemetryBudget = 200 * time.Millisecond

type wireStage struct {
	Cmd  string  `json:"cmd"`
	Exit *int    `json:"exit"`
	Out  *string `json:"out"`
	Cut  bool    `json:"cut"`
}

type wirePipe struct {
	Cwd    string      `json:"cwd"`
	Stages []wireStage `json:"stages"`
}

type wireRun struct {
	V      int        `json:"v"`
	Engine string     `json:"engine"`
	Cmd    string     `json:"cmd"`
	Cwd    string     `json:"cwd"`
	Start  int64      `json:"start"`
	End    int64      `json:"end"`
	Exit   int        `json:"exit"`
	Pipes  []wirePipe `json:"pipes"`
}

type wireMessage struct {
	Auth      string  `json:"auth"`
	SessionID string  `json:"session_id"`
	Run       wireRun `json:"run"`
}

func sendTelemetry(config *telemetryConfig, run wireRun) {
	if config == nil {
		return
	}
	_ = trySendTelemetry(config, run)
}

func trySendTelemetry(config *telemetryConfig, run wireRun) error {
	deadline := time.Now().Add(telemetryBudget)
	if run.Pipes == nil {
		run.Pipes = []wirePipe{}
	}
	message := wireMessage{
		Auth:      config.Token,
		SessionID: config.Session,
		Run:       run,
	}
	var buffer bytes.Buffer
	encoder := json.NewEncoder(&buffer)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(message); err != nil {
		return err
	}
	payload := buffer.Bytes()
	addr := fmt.Sprintf("127.0.0.1:%d", config.Port)
	remaining := time.Until(deadline)
	if remaining <= 0 {
		return errors.New("telemetry deadline")
	}
	dialer := net.Dialer{Timeout: remaining}
	conn, err := dialer.Dial("tcp", addr)
	if err != nil {
		return err
	}
	defer conn.Close()
	if err := conn.SetDeadline(deadline); err != nil {
		return err
	}
	if _, err := conn.Write(payload); err != nil {
		return err
	}
	response := make([]byte, 0, 128)
	chunk := make([]byte, 128)
	for {
		if time.Now().After(deadline) {
			return errors.New("telemetry deadline")
		}
		if err := conn.SetReadDeadline(deadline); err != nil {
			return err
		}
		n, readErr := conn.Read(chunk)
		if n > 0 {
			response = append(response, chunk[:n]...)
			if trimmed := strings.TrimSpace(string(response)); trimmed != "" {
				var value map[string]any
				if json.Unmarshal([]byte(trimmed), &value) == nil {
					if ok, _ := value["ok"].(bool); ok {
						return nil
					}
					return errors.New("telemetry rejected")
				}
			}
			if len(response) > 1024 || strings.ContainsRune(string(response), '\n') {
				break
			}
		}
		if readErr != nil {
			if errors.Is(readErr, io.EOF) {
				break
			}
			return readErr
		}
	}
	var value map[string]any
	if err := json.Unmarshal([]byte(strings.TrimSpace(string(response))), &value); err == nil {
		if ok, _ := value["ok"].(bool); ok {
			return nil
		}
	}
	return errors.New("telemetry not accepted")
}
