import json
from pathlib import Path

def obj(**p):
    return dict(type="object",additionalProperties=False,required=list(p),properties=p)
def enum(s):
    return dict(type="string",enum=s.split())
def ref(s):
    return {"$ref":"#/components/schemas/"+s}
def content(s):
    return {"application/json":{"schema":ref(s)}}
ident=dict(type="string",minLength=1,maxLength=160)
digest=dict(type="string",pattern="^[a-f0-9]{64}$")
rev=dict(type="integer",minimum=1)
digest["pattern"]="^sha256:[a-f0-9]{64}$"
ts=dict(type="string",format="date-time")
scope=enum("USER")
kind=enum("INSTALL ADOPT UNMANAGE REMOVE UPDATE REPAIR")
state=enum("DISPATCHING SUCCEEDED FAILED UNKNOWN")
optional=dict(type=["string","null"],maxLength=200)
schemas={
 "Status":obj(mcp_protocol_version=ident,server_info=obj(name=ident,version=ident),tool_manifest_digest=digest,process_identity_class=ident,process_identity_evidence_ref=optional,observed_at=ts),
 "Item":obj(litespm_registration_ref=ident,host_profile_id=ident,scope=scope,locator=ident,provenance=ident,management_state=ident,observed_fingerprint=digest,observed_at=ts,readiness=ident),
 "Inventory":obj(items=dict(type="array",maxItems=200,items=ref("Item")),next_cursor=optional,stale=dict(type="boolean")),
 "Preview":dict(oneOf=[obj(operation_kind=enum("INSTALL"),host_profile_id=ident,scope=scope,litespm_listing_ref=ident,expected_fingerprint=digest),obj(operation_kind=enum("ADOPT UNMANAGE REMOVE UPDATE REPAIR"),host_profile_id=ident,scope=scope,litespm_registration_ref=ident,expected_fingerprint=digest)]),
 "Plan":obj(plan_digest=digest,diff=dict(type="string",maxLength=65536),hazards=dict(type="array",items=ident,maxItems=100),expires_at=ts,grants_included={"const":False}),
 "Decision":obj(plan_digest=digest,host_profile_id=ident,scope=scope),
 "Approval":obj(approval_id=ident,state=enum("GRANTED"),expires_at=ts,version=rev),
 "Apply":obj(receipt_id=ident,state=state),
 "Receipt":obj(receipt_id=ident,state=state,litespm_operation_ref=optional,readback_fingerprint=optional,litespm_error_code=optional),
 "Failure":obj(code=ident,message=dict(type="string",maxLength=1024)),
}
events={
 "approved":obj(approval_id=ident,workspace_id=ident,operation_kind=kind,host_profile_id=ident,scope=scope,plan_digest=digest,expires_at=ts),
 "dispatched":obj(receipt_id=ident,approval_id=ident,apply_key_digest=digest),
 "settled":obj(receipt_id=ident,state=enum("SUCCEEDED FAILED UNKNOWN"),litespm_operation_ref=optional,readback_fingerprint=optional,litespm_error_code=optional),
 "reconciled":obj(receipt_id=ident,prior_state=state,new_state=state,litespm_operation_ref=optional),
}
paths={}
for path,method,name,body,result,status in [
 ("/package-service/status","get","packageServiceStatus",None,"Status","200"),
 ("/package-inventory","get","packageInventory",None,"Inventory","200"),
 ("/package-operations/plans","post","previewPackageOperation","Preview","Plan","200"),
 ("/package-operations/approvals","post","approvePackageOperation","Decision","Approval","201"),
 ("/package-operations/approvals/{approval_id}/apply","post","applyPackageOperation",None,"Apply","202"),
 ("/package-operations/{receipt_id}","get","readPackageOperation",None,"Receipt","200"),
 ("/package-operations/{receipt_id}/reconcile","post","reconcilePackageOperation",None,"Receipt","200")]:
    params=[{"in":"path","name":k,"required":True,"schema":ident} for k in ["approval_id","receipt_id"] if "{"+k+"}" in path]
    if result=="Inventory":
        for k,v in dict(host_profile_id=ident,scope=scope,cursor=ident,limit=dict(type="integer",minimum=1,maximum=200)).items():
            params.append({"in":"query","name":k,"required":k in ["host_profile_id","scope"],"schema":v})
    if method=="post":
        params.append({"in":"header","name":"Idempotency-Key","required":True,"schema":ident})
    if result in ("Approval","Apply"):
        params.append({"in":"header","name":"If-Match","required":result=="Apply","schema":ident})
    op=dict(operationId=name,parameters=params,responses={status:dict(description=result,content=content(result)),"default":dict(description="Typed refusal",content=content("Failure"))})
    if body:
        op["requestBody"]=dict(required=True,content=content(body))
    paths[path]={method:op}
doc=dict(openapi="3.1.0",info=dict(title="013 review only. No served routes.",version="0.1.0"),
    paths=paths,servers=[dict(url="/v1")],components=dict(schemas=schemas,securitySchemes=dict(operatorAuth=dict(type="http",scheme="bearer",bearerFormat="opaque"),workspaceContext={"type":"apiKey","in":"header","name":"X-Workspace-ID"})),
    security=[dict(operatorAuth=[],workspaceContext=[])])
for file,data in [("operator.json",doc),("event-payloads.json",{"package.operation."+k+".v1":v for k,v in events.items()})]:
    Path(__file__).with_name(file).write_text(json.dumps(data,indent=2)+"\n",encoding="utf8")
