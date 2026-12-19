package main

import (
	"context"
	"errors"
	"io"
	"os"
	"time"

	"github.com/spf13/cobra"

	"github.com/samir2015dzh/aide/internal/provider/acp/dshnative"
)

// dshBridgeACPCommand is `aided dsh-bridge acp`: ACP on stdio with the DSH
// Host as the agent, through the Aide plugin in DSH Desktop (工单 #303).
// aided runs it as it runs any ACP agent, in place of a DSH of its own, so
// the session is DSH Desktop's.
func dshBridgeACPCommand() *cobra.Command {
	var home string
	cmd := &cobra.Command{
		Use: "acp", Short: "Serve ACP on stdio for one session in DSH Desktop (aided runs it)", Args: cobra.NoArgs, Hidden: true,
		RunE: func(cmd *cobra.Command, _ []string) error {
			ctx, cancel := context.WithTimeout(cmd.Context(), 10*time.Second)
			defer cancel()
			b, err := dshnative.DialBridge(ctx, home)
			if err != nil {
				return err
			}
			conn, err := b.ACP(ctx)
			if err != nil {
				b.Close()
				return err
			}
			return relay(conn, os.Stdin, os.Stdout)
		},
	}
	cmd.Flags().StringVar(&home, "home", "", "the DSH home")
	cmd.MarkFlagRequired("home")
	return cmd
}

// relay passes in to conn and conn to out, until in ends (aided is done:
// conn is closed) or conn does (DSH Desktop closed: an error).
func relay(conn io.ReadWriteCloser, in io.Reader, out io.Writer) error {
	done := make(chan struct{})
	go func() {
		io.Copy(conn, in)
		close(done)
		conn.Close()
	}()
	io.Copy(out, conn)
	select {
	case <-done:
		return nil
	default:
		return errors.New("DSH Desktop closed the connection: it was closed or restarted, or its Aide plugin was turned off; the session is kept in DSH, and goes on with your next message once DSH Desktop is open")
	}
}
