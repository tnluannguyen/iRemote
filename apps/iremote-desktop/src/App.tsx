import { useEffect } from "react";
import { ClientApp } from "./ClientApp";
import { HostApp } from "./HostApp";

export default function App() {
  useEffect(() => {
    document.title = __APP_ROLE__ === "host" ? "iShine" : "iRemote";
  }, []);

  return __APP_ROLE__ === "host" ? <HostApp /> : <ClientApp />;
}
