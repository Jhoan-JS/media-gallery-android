package tgengine

import (
	"context"
	"sync"
	"testing"
	"time"
)

// Signals that Request has created its deadline under the client mutex.
type observedSessionContext struct {
	context.Context
	started chan struct{}
	once    sync.Once
}

func (c *observedSessionContext) Done() <-chan struct{} {
	c.once.Do(func() { close(c.started) })
	return c.Context.Done()
}

func TestCloseUnblocksPendingRequest(t *testing.T) {
	root, cancel := context.WithCancel(context.Background())
	defer cancel()
	ctx := &observedSessionContext{Context: root, started: make(chan struct{})}
	c := &Client{
		ctx:     ctx,
		cancel:  cancel,
		ready:   make(chan struct{}),
		done:    make(chan struct{}),
		storage: &sessionStore{},
	}
	// Exercise the request waiting for the connection without opening a socket.
	c.start.Do(func() {})
	request := make(chan error, 1)
	go func() {
		_, err := c.Request(`{"op":"status"}`)
		request <- err
	}()
	select {
	case <-ctx.started:
	case <-time.After(3 * time.Second):
		t.Fatal("request did not start")
	}
	closed := make(chan struct{})
	go func() {
		c.Close()
		close(closed)
	}()
	select {
	case err := <-request:
		if err == nil || (err.Error() != "CLOSED" && err.Error() != "CLIENT_CLOSED") {
			t.Fatalf("unexpected request result: %v", err)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("request kept waiting after closing its session")
	}
	select {
	case <-closed:
	case <-time.After(3 * time.Second):
		t.Fatal("client close did not finish")
	}
}
