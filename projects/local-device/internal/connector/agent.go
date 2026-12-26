package connector

import (
	"context"
	"errors"
	"sync"

	"fastgpt.local/local-device/internal/executor"
	"fastgpt.local/local-device/internal/grant"
	"fastgpt.local/local-device/internal/operation"
	"fastgpt.local/local-device/internal/protocol"
)

// Each socket owns its own host. Unlike journalled shell commands an unfinished
// exchange is not replayable and must be cancelled immediately on disconnect.
type agentSession struct {
	binary  string
	grants  *grant.Manager
	service *operation.Service
	mu      sync.Mutex
	current *agentTurn
}

type agentTurn struct {
	id      operation.Query
	ctx     context.Context
	cancel  context.CancelFunc
	done    chan struct{}
	process *executor.HostProcess

	// Never hold the session lock while blocked in stdio: close has to be able
	// to cancel a running tool even when it produces no output.
	io            sync.Mutex
	next          uint32
	input, output []byte
}

func (s *agentSession) open(parent context.Context, id operation.Query) error {
	if s.binary == "" || s.grants == nil {
		return errors.New("agent_unavailable")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.current != nil {
		return errors.New("device_busy")
	}
	// Use the approved local path only. The wire request has no cwd, executable
	// or environment fields and a browser-only grant cannot enter Prepare.
	ctx, request, cancel, err := s.grants.Prepare(parent, operation.Request{ID: id.ID, GrantID: id.GrantID, GrantVersion: id.GrantVersion})
	if err != nil {
		return err
	}
	ctx, release, err := s.service.Begin(ctx, request)
	if err != nil {
		cancel()
		return err
	}
	process, err := executor.StartHost(ctx, s.binary, request.Workdir)
	if err != nil {
		release()
		cancel()
		return errors.New("agent_unavailable")
	}
	t := &agentTurn{id: id, ctx: ctx, cancel: cancel, done: make(chan struct{}), process: process, next: 1}
	s.current = t
	go func() {
		<-ctx.Done()
		process.Close()
		release()
		cancel()
		s.mu.Lock()
		s.current = nil
		close(t.done)
		s.mu.Unlock()
	}()
	return nil
}

func (s *agentSession) active() *agentTurn {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.current
}

func (s *agentSession) shutdown() {
	if t := s.active(); t != nil {
		t.cancel()
		<-t.done
	}
}

func (s *agentSession) exchange(q protocol.AgentRequest) (protocol.AgentResult, error) {
	empty := protocol.AgentResult{}
	t := s.active()
	if t == nil || t.id != q.Query {
		return empty, errors.New("agent_session_closed")
	}
	if q.Op == "close" {
		// An aborted request may have been dropped in transit; don't require a
		// sequence number here. The full operation/grant identity must match.
		t.cancel()
		<-t.done
		return empty, nil
	}
	if !t.io.TryLock() {
		return empty, errors.New("device_busy")
	}
	defer t.io.Unlock()
	if t.next != q.Seq || (q.Op == "pull") != (len(t.output) > 0) {
		return empty, errors.New("agent_frame_invalid")
	}
	t.next++
	request := operation.Request{ID: q.ID, GrantID: q.GrantID, GrantVersion: q.GrantVersion}
	if t.ctx.Err() != nil || s.grants.Authorize(request) != nil {
		return empty, errors.New("grant_revoked")
	}
	if q.Op == "write" {
		if len(t.input)+len(q.Data) > executor.AgentFrameBytes {
			t.cancel()
			return empty, errors.New("agent_frame_too_large")
		}
		t.input = append(t.input, q.Data...)
		if !*q.Final {
			return empty, nil
		}
		reply, err := t.process.Exchange(t.input)
		t.input = nil
		if err != nil {
			t.cancel()
			return empty, err
		}
		t.output = reply
	}
	if t.ctx.Err() != nil || s.grants.Authorize(request) != nil {
		return empty, errors.New("grant_revoked")
	}
	n := min(len(t.output), protocol.AgentChunkBytes)
	result := protocol.AgentResult{Data: t.output[:n], More: n < len(t.output)}
	t.output = t.output[n:]
	if !result.More {
		t.output = nil
	}
	return result, nil
}

func (s *agentSession) response(frame protocol.Frame, openErr error) protocol.Frame {
	response := protocol.Frame{Version: protocol.Version, Epoch: frame.Epoch, RequestID: frame.RequestID, OperationID: frame.OperationID}
	result, err := protocol.AgentResult{}, openErr
	if frame.AgentRequest.Op != "open" {
		result, err = s.exchange(*frame.AgentRequest)
	}
	if err != nil {
		response.Type = "agent_error"
		response.Error = "agent_execution_failed"
		switch err.Error() {
		case "agent_unavailable", "agent_session_closed", "agent_frame_invalid", "agent_frame_too_large", "device_paused", "device_busy", "grant_revoked":
			response.Error = err.Error()
		}
	} else {
		response.Type = "agent_result"
		response.AgentResult = &result
	}
	return response
}
