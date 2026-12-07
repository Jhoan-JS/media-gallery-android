package tgengine

import (
	"context"
	"strings"
	"time"

	"github.com/gotd/td/tg"
)

func (c *Client) channelUnavailable(ctx context.Context, channel *tg.Channel) bool {
	if channel.Noforwards {
		return true
	}
	if len(channel.RestrictionReason) == 0 {
		return channel.Restricted
	}
	return c.restrictionApplies(ctx, channel.RestrictionReason)
}

func (c *Client) restrictionApplies(ctx context.Context, reasons []tg.RestrictionReason) bool {
	// Only exclude reasons scoped to a different platform. Applicable reasons, including age gates, stay blocked.
	var platforms []string
	for _, reason := range reasons {
		if reason.Reason == "" {
			return true
		}
		for _, platform := range strings.Split(reason.Platform, "-") {
			if platform == "" || platform == "android" || platform == "all" || strings.ContainsAny(platform, " \t\r\n") {
				return true
			}
			platforms = append(platforms, platform)
		}
	}
	extra := c.extraRestrictionPlatforms(ctx)
	if extra == nil {
		return true
	}
	for _, platform := range platforms {
		if extra[platform] {
			return true
		}
	}
	return false
}

func (c *Client) extraRestrictionPlatforms(ctx context.Context) map[string]bool {
	if time.Now().Before(c.restrictionRefresh) {
		return c.restrictionPlatforms
	}
	c.restrictionPlatforms = nil
	c.restrictionRefresh = time.Now().Add(10 * time.Second)
	configCtx, cancel := context.WithTimeout(ctx, 4*time.Second)
	defer cancel()
	response, err := c.api.HelpGetAppConfig(configCtx, 0)
	if err != nil {
		return nil
	}
	config, ok := response.(*tg.HelpAppConfig)
	if !ok {
		return nil
	}
	object, ok := config.Config.(*tg.JSONObject)
	if !ok {
		return nil
	}
	platforms := map[string]bool{}
	found := false
	for _, field := range object.Value {
		if field.Key != "restriction_add_platforms" {
			continue
		}
		list, ok := field.Value.(*tg.JSONArray)
		if !ok || found {
			return nil
		}
		found = true
		for _, value := range list.Value {
			platform, ok := value.(*tg.JSONString)
			if !ok || platform.Value == "" || strings.ContainsAny(platform.Value, "- \t\r\n") {
				return nil
			}
			platforms[platform.Value] = true
		}
	}
	c.restrictionPlatforms = platforms
	c.restrictionRefresh = time.Now().Add(time.Minute)
	return platforms
}
