/**
 * The capability list as the page sees it.
 *
 * It starts from the local list — which lets the page render before any request
 * completes — and adopts the server's answer once it arrives. The server is the
 * authority: a build of picro compiled without a feature says so, and the page
 * hides the entry.
 */

import { useEffect, useRef, useState } from "react";

import {
  MISSING,
  SUPPORTED,
  type CapabilitiesResponse,
  type MissingCapability,
} from "@/lib/capabilities";

export type CapabilityState = {
  supported: string[];
  missing: MissingCapability[];
  /** The server's product name, for messages. */
  product: string;
  /** The server's answer has arrived; the local list is a stand-in until then. */
  confirmed: boolean;
  supports: (key: string) => boolean;
};

export function useCapabilities(): CapabilityState {
  const [supported, setSupported] = useState<string[]>([...SUPPORTED]);
  const [missing, setMissing] = useState<MissingCapability[]>([...MISSING]);
  const [product, setProduct] = useState("picro Web UI");
  const [confirmed, setConfirmed] = useState(false);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    fetch("/api/capabilities")
      .then((response) => {
        if (!response.ok) {
          throw new Error(`HTTP ${response.status}`);
        }
        return response.json() as Promise<CapabilitiesResponse>;
      })
      .then((body) => {
        if (!mounted.current) {
          return;
        }
        setSupported(body.supported.map((entry) => entry.key));
        setMissing(body.unsupported);
        setProduct(body.product);
        setConfirmed(true);
      })
      .catch(() => {
        // An older server without the endpoint still works: the local list is
        // what this page was built against, so it stays in use.
      });
    return () => {
      mounted.current = false;
    };
  }, []);

  return {
    supported,
    missing,
    product,
    confirmed,
    supports: (key: string) => supported.includes(key),
  };
}
