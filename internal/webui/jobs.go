package webui

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"sync"
	"time"
)

const (
	maxRetainedJobs = 100
	maxJobLogs      = 200
	maxLogBytes     = 4096
)

type jobRunner func(context.Context, ProgressReporter) (any, error)

type queuedJob struct {
	job             Job
	runner          jobRunner
	cancel          context.CancelFunc
	cancelRequested bool
}

type jobQueue struct {
	mu     sync.Mutex
	jobs   map[string]*queuedJob
	order  []string
	wake   chan struct{}
	ctx    context.Context
	cancel context.CancelFunc
	done   chan struct{}
	close  sync.Once
}

func newJobQueue() *jobQueue {
	ctx, cancel := context.WithCancel(context.Background())
	queue := &jobQueue{
		jobs:   make(map[string]*queuedJob),
		wake:   make(chan struct{}, 1),
		ctx:    ctx,
		cancel: cancel,
		done:   make(chan struct{}),
	}
	go queue.work()
	return queue
}

func (queue *jobQueue) enqueue(jobType OperationType, scope Scope, request any, runner jobRunner) (Job, error) {
	encoded, err := json.Marshal(request)
	if err != nil {
		return Job{}, fmt.Errorf("encode job request: %w", err)
	}
	id, err := newJobID()
	if err != nil {
		return Job{}, fmt.Errorf("create job id: %w", err)
	}
	queue.mu.Lock()
	defer queue.mu.Unlock()
	if queue.ctx.Err() != nil {
		return Job{}, NewError(503, "server_stopping", "the UI server is stopping", nil)
	}
	queue.pruneForEnqueueLocked()
	if len(queue.order) >= maxRetainedJobs {
		return Job{}, NewError(503, "queue_full", "the job queue is full", nil)
	}
	now := time.Now().UTC()
	entry := &queuedJob{
		job: Job{
			ID: id, Type: jobType, Scope: scope, Status: JobQueued,
			CreatedAt: now, Logs: []string{}, Request: encoded,
		},
		runner: runner,
	}
	queue.jobs[id] = entry
	queue.order = append(queue.order, id)
	queue.notify()
	return cloneJob(entry.job), nil
}

func (queue *jobQueue) list() []Job {
	queue.mu.Lock()
	defer queue.mu.Unlock()
	result := make([]Job, 0, len(queue.order))
	for index := len(queue.order) - 1; index >= 0; index-- {
		if entry := queue.jobs[queue.order[index]]; entry != nil {
			result = append(result, cloneJob(entry.job))
		}
	}
	return result
}

func (queue *jobQueue) get(id string) (Job, bool) {
	queue.mu.Lock()
	defer queue.mu.Unlock()
	entry, ok := queue.jobs[id]
	if !ok {
		return Job{}, false
	}
	return cloneJob(entry.job), true
}

func (queue *jobQueue) cancelJob(id string) (Job, bool) {
	queue.mu.Lock()
	defer queue.mu.Unlock()
	entry, ok := queue.jobs[id]
	if !ok {
		return Job{}, false
	}
	switch entry.job.Status {
	case JobQueued:
		now := time.Now().UTC()
		entry.job.Status = JobCancelled
		entry.job.Phase = "cancelled"
		entry.job.CompletedAt = &now
	case JobRunning:
		entry.cancelRequested = true
		entry.job.Phase = "cancelling"
		if entry.cancel != nil {
			entry.cancel()
		}
	}
	return cloneJob(entry.job), true
}

func (queue *jobQueue) closeQueue(timeout time.Duration) {
	queue.close.Do(func() {
		queue.cancel()
		queue.notify()
		timer := time.NewTimer(timeout)
		defer timer.Stop()
		select {
		case <-queue.done:
		case <-timer.C:
		}
	})
}

func (queue *jobQueue) work() {
	defer close(queue.done)
	for {
		if queue.ctx.Err() != nil {
			queue.cancelPending()
			return
		}
		entry := queue.next()
		if entry == nil {
			select {
			case <-queue.ctx.Done():
				queue.cancelPending()
				return
			case <-queue.wake:
				continue
			}
		}
		jobCtx, cancel := context.WithCancel(queue.ctx)
		queue.mu.Lock()
		if entry.job.Status != JobQueued {
			queue.mu.Unlock()
			cancel()
			continue
		}
		now := time.Now().UTC()
		entry.job.Status = JobRunning
		entry.job.Phase = "running"
		entry.job.StartedAt = &now
		entry.cancel = cancel
		queue.mu.Unlock()

		result, err := runJob(entry.runner, jobCtx, jobProgress{queue: queue, id: entry.job.ID})
		cancel()
		queue.finish(entry.job.ID, result, err)
	}
}

func (queue *jobQueue) next() *queuedJob {
	queue.mu.Lock()
	defer queue.mu.Unlock()
	for _, id := range queue.order {
		if entry := queue.jobs[id]; entry != nil && entry.job.Status == JobQueued {
			return entry
		}
	}
	return nil
}

func (queue *jobQueue) finish(id string, result any, err error) {
	queue.mu.Lock()
	defer queue.mu.Unlock()
	entry := queue.jobs[id]
	if entry == nil {
		return
	}
	now := time.Now().UTC()
	entry.job.Result = result
	entry.job.CompletedAt = &now
	entry.cancel = nil
	if errors.Is(err, context.Canceled) || entry.cancelRequested || entry.job.Status == JobCancelled || queue.ctx.Err() != nil {
		entry.job.Status = JobCancelled
		entry.job.Phase = "cancelled"
	} else if err != nil {
		entry.job.Status = JobFailed
		entry.job.Phase = "failed"
		entry.job.Error = jobError(err)
	} else {
		entry.job.Status = JobSucceeded
		entry.job.Phase = "complete"
	}
}

func runJob(runner jobRunner, ctx context.Context, progress ProgressReporter) (result any, err error) {
	defer func() {
		if recovered := recover(); recovered != nil {
			err = NewError(500, "operation_panic", "the operation stopped unexpectedly", nil)
		}
	}()
	return runner(ctx, progress)
}

func (queue *jobQueue) cancelPending() {
	queue.mu.Lock()
	defer queue.mu.Unlock()
	now := time.Now().UTC()
	for _, entry := range queue.jobs {
		if entry.job.Status == JobQueued {
			entry.job.Status = JobCancelled
			entry.job.Phase = "cancelled"
			entry.job.CompletedAt = &now
		}
	}
}

func (queue *jobQueue) pruneForEnqueueLocked() {
	for len(queue.order) >= maxRetainedJobs {
		remove := -1
		for index, id := range queue.order {
			entry := queue.jobs[id]
			if entry == nil || isTerminal(entry.job.Status) {
				remove = index
				break
			}
		}
		if remove < 0 {
			return
		}
		delete(queue.jobs, queue.order[remove])
		queue.order = append(queue.order[:remove], queue.order[remove+1:]...)
	}
}

func isTerminal(status JobStatus) bool {
	return status == JobSucceeded || status == JobFailed || status == JobCancelled
}

func (queue *jobQueue) notify() {
	select {
	case queue.wake <- struct{}{}:
	default:
	}
}

type jobProgress struct {
	queue *jobQueue
	id    string
}

func (progress jobProgress) Phase(message string) {
	progress.queue.mu.Lock()
	if entry := progress.queue.jobs[progress.id]; entry != nil && entry.job.Status == JobRunning {
		entry.job.Phase = message
	}
	progress.queue.mu.Unlock()
}

func (progress jobProgress) Log(message string) {
	if len(message) > maxLogBytes {
		message = message[:maxLogBytes]
	}
	progress.queue.mu.Lock()
	if entry := progress.queue.jobs[progress.id]; entry != nil && entry.job.Status == JobRunning {
		entry.job.Logs = append(entry.job.Logs, message)
		if len(entry.job.Logs) > maxJobLogs {
			entry.job.Logs = append([]string(nil), entry.job.Logs[len(entry.job.Logs)-maxJobLogs:]...)
		}
	}
	progress.queue.mu.Unlock()
}

func jobError(err error) *JobError {
	var apiError *Error
	if errors.As(err, &apiError) {
		return &JobError{Code: apiError.Code, Message: apiError.Message, Details: apiError.Details}
	}
	return &JobError{Code: "operation_failed", Message: err.Error()}
}

func cloneJob(job Job) Job {
	job.Logs = append([]string{}, job.Logs...)
	job.Request = append(json.RawMessage(nil), job.Request...)
	if job.Error != nil {
		errorCopy := *job.Error
		job.Error = &errorCopy
	}
	return job
}

func newJobID() (string, error) {
	buffer := make([]byte, 12)
	if _, err := rand.Read(buffer); err != nil {
		return "", err
	}
	return hex.EncodeToString(buffer), nil
}
