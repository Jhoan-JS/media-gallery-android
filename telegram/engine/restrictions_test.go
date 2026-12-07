package tgengine

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"testing"

	"github.com/gotd/td/bin"
	"github.com/gotd/td/tg"
)

type restrictionFixture struct {
	channel     *tg.Channel
	message     *tg.Message
	config      tg.JSONValueClass
	configCalls int
	file        fileInvoker
}

func (f *restrictionFixture) Invoke(_ context.Context, request bin.Encoder, out bin.Decoder) error {
	switch request.(type) {
	case *tg.MessagesGetDialogsRequest:
		out.(*tg.MessagesDialogsBox).Dialogs = &tg.MessagesDialogs{
			Chats:   []tg.ChatClass{f.channel},
			Dialogs: []tg.DialogClass{&tg.Dialog{Peer: f.message.PeerID}},
		}
	case *tg.MessagesGetHistoryRequest, *tg.ChannelsGetMessagesRequest:
		out.(*tg.MessagesMessagesBox).Messages = &tg.MessagesChannelMessages{
			Chats: []tg.ChatClass{f.channel}, Messages: []tg.MessageClass{f.message},
		}
	case *tg.UploadGetFileRequest:
		return f.file.Invoke(context.Background(), request, out)
	case *tg.HelpGetAppConfigRequest:
		f.configCalls++
		if f.config == nil {
			return errors.New("configuration unavailable")
		}
		out.(*tg.HelpAppConfigBox).AppConfig = &tg.HelpAppConfig{Config: f.config}
	default:
		return errors.New("unexpected RPC")
	}
	return nil
}

func TestAndroidRestrictionMatchesListingHistoryAndLocator(t *testing.T) {
	ios := []tg.RestrictionReason{{Platform: "ios", Reason: "terms"}}
	android := []tg.RestrictionReason{{Platform: "ios-android", Reason: "terms"}}
	all := []tg.RestrictionReason{{Platform: "all", Reason: "terms"}}
	sensitive := []tg.RestrictionReason{{Platform: "android", Reason: "sensitive"}}
	config := &tg.JSONObject{}
	extra := &tg.JSONObject{Value: []tg.JSONObjectValue{{Key: "restriction_add_platforms",
		Value: &tg.JSONArray{Value: []tg.JSONValueClass{&tg.JSONString{Value: "ios"}}}}}}
	malformedConfig := &tg.JSONObject{Value: []tg.JSONObjectValue{{Key: "restriction_add_platforms", Value: &tg.JSONString{Value: "ios"}}}}
	for _, tc := range []struct {
		name                        string
		chatReasons, messageReasons []tg.RestrictionReason
		config                      tg.JSONValueClass
		forwardingBlocked           bool
		chatAllowed, videoAllowed   bool
	}{
		{"other platform can be viewed directly", ios, ios, config, false, true, true},
		{"Android chat restriction", android, nil, config, false, false, false},
		{"all platforms", all, nil, config, false, false, false},
		{"server added platform", ios, nil, extra, false, false, false},
		{"missing app configuration", ios, nil, nil, false, false, false},
		{"malformed app configuration", ios, nil, malformedConfig, false, false, false},
		{"missing restriction reasons", nil, nil, config, false, false, false},
		{"protected chat", ios, nil, config, true, false, false},
		{"age gate on the message", ios, sensitive, config, false, true, false},
		{"Android restriction on the message", ios, android, config, false, true, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			p := peer{Kind: "channel", ID: "1", Hash: "2"}
			doc := &tg.Document{ID: 3, AccessHash: 4, DCID: 1, Size: 3, MimeType: "video/mp4", FileReference: []byte{1, 2}}
			f := &restrictionFixture{
				channel: &tg.Channel{ID: 1, AccessHash: 2, Title: "Synthetic channel", Restricted: true, RestrictionReason: tc.chatReasons, Noforwards: tc.forwardingBlocked},
				message: &tg.Message{ID: 5, PeerID: &tg.PeerChannel{ChannelID: 1}, Media: &tg.MessageMediaDocument{Document: doc}},
				config:  tc.config,
			}
			c := &Client{api: tg.NewClient(f), userID: 17}
			ctx := context.Background()
			// Record the revision of this same video before applying the message metadata.
			baseline, err := c.message(ctx, p, f.message.ID)
			if tc.chatAllowed && err != nil {
				t.Errorf("allowed channel did not yield the original video: %v", err)
			}
			f.message.RestrictionReason = tc.messageReasons
			raw, err := c.chats(ctx, request{Limit: 10, Folder: 1})
			if err != nil {
				t.Fatal(err)
			}
			chats := raw.(map[string]any)["chats"].([]chatRow)
			if len(chats) != 1 || chats[0].Unavailable == tc.chatAllowed {
				t.Errorf("listing unavailable=%v, want allowed=%v", chats, tc.chatAllowed)
			}
			page, err := c.page(ctx, request{Peer: p, Limit: 10})
			if !tc.chatAllowed {
				if err == nil || err.Error() != "PROTECTED_CONTENT" {
					t.Errorf("blocked history: %v", err)
				}
			} else if err != nil || (len(page.(pageResult).Items) == 1) != tc.videoAllowed {
				t.Errorf("history result = %v, %v", page, err)
			}
			item, err := c.message(ctx, p, f.message.ID)
			if (err == nil && item != nil) != tc.videoAllowed {
				t.Errorf("message lookup result = %v, %v", item, err)
			}
			if tc.videoAllowed && baseline != nil {
				c.ctx = ctx
				c.ready = make(chan struct{})
				close(c.ready)
				c.start.Do(func() {}) // The invoker replaces the network session.
				c.storage = &sessionStore{pending: []byte(`{"Version":1,"Data":{"DC":1}}`)}
				c.verified = map[string]verifiedMedia{}
				f.file.data = []byte{10, 20, 30}
				request, err := json.Marshal(readRequest{Locator: baseline.Locator, Length: len(f.file.data)})
				if err != nil {
					t.Fatal(err)
				}
				got, err := c.Read(string(request))
				if err != nil || !bytes.Equal(got, f.file.data) {
					t.Fatalf("direct playback range = %v, %v", got, err)
				}
				f.channel.Noforwards = true
				if _, err := c.Read(string(request)); err == nil || err.Error() != "PROTECTED_CONTENT" || len(f.file.offsets) != 1 {
					t.Fatalf("playback read admitted a newly protected message: %v", err)
				}
			}
			if f.configCalls > 1 {
				t.Errorf("app config requested %d times for one client", f.configCalls)
			}
		})
	}
}
